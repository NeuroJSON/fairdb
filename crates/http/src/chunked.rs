//! Responses written as they are sent: a writer on a thread of its own fills a buffer that
//! goes out in chunks, so a long listing is neither built as a tree nor held whole. BJData
//! containers are written without counts (`{ ... }`, `[ ... ]`), which BJData allows, so
//! nothing needs to be known before the first row goes out, as with JSON.
//!
//! An answer that fits in one chunk is sent with its `Content-Length`; a longer one is
//! chunked. An error before the first chunk is the request's error; after it, the
//! connection is cut, as a JSON listing's would be.

use crate::util::ApiError;
use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use lounge_jvalue::JValue;
use tokio::sync::mpsc;

/// The size of a chunk.
pub const CHUNK: usize = 1 << 20;

enum Msg {
    /// More of a streamed answer.
    Data(Bytes),
    /// The whole answer, before any chunk was sent.
    Whole(Vec<u8>),
    /// Failed before any chunk was sent.
    Fail(ApiError),
    /// Failed after: the stream ends in an error.
    Cut,
}

/// The client went away: the writer stops.
#[derive(Debug)]
pub struct Gone;

/// Where a writer puts its bytes.
pub struct Out {
    pub buf: Vec<u8>,
    tx: mpsc::Sender<Msg>,
    sent: bool,
}

impl Out {
    /// Sends the buffer once it holds a chunk.
    pub fn flush_if_full(&mut self) -> Result<(), Gone> {
        if self.buf.len() >= CHUNK {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Gone> {
        let chunk = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK + CHUNK / 4)));
        self.sent = true;
        self.tx.blocking_send(Msg::Data(chunk)).map_err(|_| Gone)
    }

    /// Raw bytes.
    pub fn put(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// A BJData object key.
    pub fn key(&mut self, k: &str) {
        lounge_bjdata::write_key(&mut self.buf, k);
    }

    /// A BJData string.
    pub fn str(&mut self, v: &str) {
        lounge_bjdata::write_string(&mut self.buf, v);
    }

    /// Any value, in BJData.
    pub fn value(&mut self, v: &JValue) -> Result<(), ApiError> {
        lounge_bjdata::encode_into(v, &lounge_bjdata::WriteOptions::storage(), &mut self.buf)
            .map_err(|e| ApiError::new(500, "internal_server_error", e.to_string()))
    }

    /// An unsigned integer, in BJData.
    pub fn uint(&mut self, n: u64) -> Result<(), ApiError> {
        self.value(&JValue::UInt(n))
    }
}

/// An error a writer returns: the request's, or the client gone.
pub enum Stop {
    Err(ApiError),
    Gone,
}

impl From<ApiError> for Stop {
    fn from(e: ApiError) -> Stop {
        Stop::Err(e)
    }
}

impl From<Gone> for Stop {
    fn from(_: Gone) -> Stop {
        Stop::Gone
    }
}

impl From<lounge_db::Error> for Stop {
    fn from(e: lounge_db::Error) -> Stop {
        Stop::Err(e.into())
    }
}

/// Runs `write` on a thread and answers with what it writes, of this media type. Call from
/// a blocking context: it waits for the first chunk.
pub fn respond(
    content_type: &'static str,
    write: impl FnOnce(&mut Out) -> Result<(), Stop> + Send + 'static,
) -> Result<Response, ApiError> {
    let (tx, mut rx) = mpsc::channel::<Msg>(4);
    // on the blocking pool, whose threads are reused (a thread of its own per request costs
    // more than a small listing), or a thread of its own outside a runtime
    let run = move || {
        let mut out = Out {
            buf: Vec::with_capacity(64 * 1024),
            tx: tx.clone(),
            sent: false,
        };
        let r = write(&mut out);
        let msg = match (r, out.sent) {
            (Ok(()), false) => Msg::Whole(std::mem::take(&mut out.buf)),
            (Ok(()), true) => {
                let _ = out.flush();
                return;
            }
            (Err(Stop::Err(e)), false) => Msg::Fail(e),
            (Err(Stop::Err(_)), true) => Msg::Cut,
            (Err(Stop::Gone), _) => return,
        };
        let _ = tx.blocking_send(msg);
    };
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => drop(rt.spawn_blocking(run)),
        Err(_) => drop(std::thread::spawn(run)),
    }
    match rx.blocking_recv() {
        Some(Msg::Whole(b)) => {
            let mut r = Response::new(Body::from(b));
            r.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("must-revalidate"));
            Ok(r)
        }
        Some(Msg::Fail(e)) => Err(e),
        Some(Msg::Data(first)) => {
            let rest = futures_util::stream::unfold(rx, |mut rx| async move {
                match rx.recv().await {
                    Some(Msg::Data(b)) => Some((Ok(b), rx)),
                    Some(Msg::Cut) => Some((Err(std::io::Error::other("the listing failed")), rx)),
                    _ => None,
                }
            });
            let first = futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(first) });
            let mut r = Response::new(Body::from_stream(futures_util::StreamExt::chain(first, rest)));
            r.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("must-revalidate"));
            Ok(r)
        }
        Some(Msg::Cut) | None => Err(ApiError::new(500, "internal_server_error", "the listing failed")),
    }
}
