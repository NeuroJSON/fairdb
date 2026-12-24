//! An attachment's data sent in pieces: each read when the client has taken the one before,
//! so that a download holds a piece or two in memory, however large it is.

use std::io::Read;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use fairdb_db::{Error, StoredAtt};

use crate::couch::DbHandle;
use crate::util::ApiError;

/// A piece: a chunk as the blob store keeps them, so that none is read (and decompressed)
/// twice.
const PIECE: u64 = 1 << 20;

/// The stored bytes of an attachment, in order.
struct Stored {
    h: Arc<DbHandle>,
    id: String,
    /// The attachment as if it were not encoded: its data is the stored bytes.
    att: StoredAtt,
    at: u64,
    end: u64,
    /// Compaction leaves the data alone meanwhile, even once the revision is replaced.
    _held: Vec<fairdb_db::HeldData>,
    /// What [`Read`] has not taken yet of the last piece.
    left: Bytes,
}

impl Stored {
    fn piece(&mut self) -> Result<Option<Bytes>, Error> {
        if self.at >= self.end {
            return Ok(None);
        }
        let to = ((self.at / PIECE + 1) * PIECE).min(self.end);
        let b = self.h.db.attachment_data(&self.id, &self.att, Some((self.at, to)))?;
        if b.len() as u64 != to - self.at {
            return Err(Error::Corrupt(format!("attachment {} is short of data", self.att.name)));
        }
        self.at = to;
        Ok(Some(b.into()))
    }
}

impl Read for Stored {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left.is_empty() {
            match self.piece().map_err(std::io::Error::other)? {
                Some(b) => self.left = b,
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.left.len());
        buf[..n].copy_from_slice(&self.left.split_to(n));
        Ok(n)
    }
}

enum Source {
    Stored(Box<Stored>),
    /// Decoded; how many bytes are still to skip, and to send.
    Decoded(Box<flate2::read::GzDecoder<Stored>>, u64, u64),
}

impl Source {
    fn next(&mut self) -> Result<Option<Bytes>, Error> {
        match self {
            Source::Stored(s) => s.piece(),
            Source::Decoded(d, skip, left) => {
                let bad = |e: std::io::Error| Error::Corrupt(format!("an attachment's encoded data: {e}"));
                if *skip > 0 {
                    std::io::copy(&mut d.by_ref().take(*skip), &mut std::io::sink()).map_err(bad)?;
                    *skip = 0;
                }
                if *left == 0 {
                    return Ok(None);
                }
                let want = PIECE.min(*left);
                let mut b = Vec::with_capacity(want as usize);
                d.by_ref().take(want).read_to_end(&mut b).map_err(bad)?;
                if b.len() as u64 != want {
                    return Err(Error::Corrupt("an attachment is short of data".into()));
                }
                *left -= want;
                Ok(Some(b.into()))
            }
        }
    }
}

/// Bytes `lo..hi` of an attachment as a response's body, of its data, or with `encoded` of
/// the gzip-encoded data stored. The first piece is read now: what is missing is an error, not
/// an answer cut short.
pub(crate) fn body(
    h: &Arc<DbHandle>,
    id: &str,
    a: &StoredAtt,
    (lo, hi): (u64, u64),
    encoded: bool,
) -> Result<Body, ApiError> {
    let decode = a.gzip && !encoded;
    let stored = Stored {
        h: h.clone(),
        id: id.to_string(),
        att: StoredAtt {
            gzip: false,
            length: a.encoded_length,
            ..a.clone()
        },
        at: if decode { 0 } else { lo },
        end: if decode { a.encoded_length } else { hi },
        _held: h.db.hold_attachment(id, a),
        left: Bytes::new(),
    };
    let mut src = if decode {
        Source::Decoded(Box::new(flate2::read::GzDecoder::new(stored)), lo, hi - lo)
    } else {
        Source::Stored(Box::new(stored))
    };
    let first = src.next()?.unwrap_or_default();
    if first.len() as u64 == hi - lo {
        return Ok(Body::from(first));
    }
    let rest = futures_util::stream::unfold(Some(src), |src| async move {
        let mut src = src?;
        let read = tokio::task::spawn_blocking(move || {
            let r = src.next();
            (r, src)
        });
        // (after an error the connection is closed: the client sees that data is missing)
        match read.await {
            Ok((Ok(Some(b)), src)) => Some((Ok(b), Some(src))),
            Ok((Ok(None), _)) => None,
            Ok((Err(e), _)) => {
                fairdb_log::error!("sending an attachment: {e}");
                Some((Err(std::io::Error::other(e.to_string())), None))
            }
            Err(e) => Some((Err(std::io::Error::other(e)), None)),
        }
    });
    let first = futures_util::stream::iter([Ok(first)]);
    Ok(Body::from_stream(futures_util::StreamExt::chain(first, rest)))
}

/// Several ranges of an attachment as one body: each after the text that goes before it, and
/// `end` after the last. A range is read when the one before has been taken.
pub(crate) fn parts(
    h: &Arc<DbHandle>,
    id: &str,
    a: &StoredAtt,
    ranges: Vec<(Bytes, (u64, u64))>,
    end: Bytes,
) -> Result<Body, ApiError> {
    struct Parts {
        h: Arc<DbHandle>,
        id: String,
        att: StoredAtt,
        todo: std::vec::IntoIter<(Bytes, (u64, u64))>,
        now: axum::body::BodyDataStream,
        end: Option<Bytes>,
        /// The data stays for the ranges to come too.
        _held: Vec<fairdb_db::HeldData>,
    }
    let held = h.db.hold_attachment(id, a);
    let mut todo = ranges.into_iter();
    let Some((before, first)) = todo.next() else {
        return Ok(Body::from(end));
    };
    let parts = Parts {
        now: body(h, id, a, first, false)?.into_data_stream(),
        h: h.clone(),
        id: id.to_string(),
        att: a.clone(),
        todo,
        end: Some(end),
        _held: held,
    };
    let rest = futures_util::stream::unfold(Some(parts), |parts| async move {
        let mut p = parts?;
        match futures_util::StreamExt::next(&mut p.now).await {
            Some(Ok(b)) => return Some((Ok(b), Some(p))),
            Some(Err(e)) => return Some((Err(std::io::Error::other(e)), None)),
            None => {}
        }
        let Some((before, range)) = p.todo.next() else {
            return p.end.take().map(|end| (Ok(end), None));
        };
        let opened = tokio::task::spawn_blocking(move || {
            let b = body(&p.h, &p.id, &p.att, range, false);
            (b, p)
        });
        match opened.await {
            Ok((Ok(b), mut p)) => {
                p.now = b.into_data_stream();
                Some((Ok(before), Some(p)))
            }
            Ok((Err(e), _)) => {
                fairdb_log::error!("sending an attachment: {}", e.reason);
                Some((Err(std::io::Error::other(e.reason)), None))
            }
            Err(e) => Some((Err(std::io::Error::other(e)), None)),
        }
    });
    let first = futures_util::stream::iter([Ok(before)]);
    Ok(Body::from_stream(futures_util::StreamExt::chain(first, rest)))
}
