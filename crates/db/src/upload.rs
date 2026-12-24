//! An attachment stored as it comes, ahead of the document that will have it.
//!
//! Its bytes go to the store a few chunks at a time, each time in a short transaction of its
//! own, so that other writers wait for one of these at most and none of the data is kept in
//! memory; then its manifest, and last (by the caller) the document's update, which refers to
//! it. What is stored is, to the byte, what an attachment given whole becomes
//! ([`crate::atts::resolve`]).
//!
//! Until then nothing refers to the data. Compaction leaves it alone while the upload lives
//! (`held`), and removes it once the upload is given up, or its server killed: [`LOOSE`] tells
//! it to look for chunks no blob has.
//!
//! These commits do not wait for the disk (the document's does, and makes them durable), but
//! for one every [`SYNC_EVERY`] bytes: else the last would write out all of it at once, with
//! every other writer waiting.

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use fairdb_blobstore::{BlobId, CHUNK};
use fairdb_storage::Reader;
use md5::{Digest, Md5};
use sha2::Sha256;

use crate::atts::AttCompression;
use crate::db::{u64_be, META, STALE};
use crate::{Database, Error, StoredAtt};

/// Set while the store may have chunks that no blob has.
pub(crate) const LOOSE: &[u8] = b"loose_chunks";
/// Bytes hashed, compressed and stored at a time.
const BATCH: usize = 4 * CHUNK;
const SYNC_EVERY: u64 = 32 << 20;

/// A chunk: its id, and its bytes as the store has them.
pub type Chunk = ([u8; 32], Vec<u8>);

/// Where an upload's data goes: a database file here ([`local`]), or one on another node.
///
/// An answer of [`Error::Unavailable`] (its node is gone) takes a destination out of the
/// upload, which goes on while it has another; that copy of the document's shard then
/// refuses the document (it has no such data), and gets both by internal replication.
pub trait Destination: Send + Sync {
    /// Whether the data is there already, whole; it is then kept until the upload ends.
    fn has(&mut self, blob: &BlobId) -> Result<bool, Error>;
    /// Stores the next chunks.
    fn chunks(&mut self, list: &[Chunk]) -> Result<(), Error>;
    /// All of them are stored: they are this blob.
    fn finish(&mut self, blob: &BlobId, len: u64, chunks: &[[u8; 32]]) -> Result<(), Error>;
    /// The end: a stored revision has the data, or (not `used`) it is for nothing.
    fn end(&mut self, used: bool) -> Result<(), Error>;
}

/// An upload's data in one database file.
#[derive(Default)]
pub(crate) struct Sink {
    held: Vec<crate::HeldData>,
    /// Bytes this upload added.
    added: u64,
    unsynced: u64,
}

impl Sink {
    fn has(&mut self, db: &Database, blob: &BlobId) -> Result<bool, Error> {
        let held = db.held().hold(&[*blob], &[]);
        let there = fairdb_blobstore::len(&db.store().read()?, blob)?.is_some();
        if there {
            self.held.push(held);
        }
        Ok(there)
    }

    fn chunks(&mut self, db: &Database, list: &[Chunk]) -> Result<(), Error> {
        let ids: Vec<[u8; 32]> = list.iter().map(|(id, _)| *id).collect();
        // before they are looked for: what is there now stays
        self.held.push(db.held().hold(&[], &ids));
        let bytes: u64 = list.iter().map(|(_, p)| p.len() as u64).sum();
        self.unsynced += bytes;
        let sync = self.unsynced >= SYNC_EVERY;
        let mut w = db.write_txn()?;
        w.set_durable(sync)?;
        if w.get(META, LOOSE)?.is_none() {
            w.put(META, LOOSE, &[1])?;
        }
        let mut added = 0;
        for (id, packed) in list {
            added += fairdb_blobstore::put_chunk(&mut w, id, packed)?;
        }
        w.commit()?;
        self.added += added;
        if sync {
            self.unsynced = 0;
        }
        Ok(())
    }

    fn finish(&mut self, db: &Database, blob: &BlobId, len: u64, chunks: &[[u8; 32]]) -> Result<(), Error> {
        let held = db.held().hold(&[*blob], &[]);
        let mut w = db.write_txn()?;
        w.set_durable(false)?;
        fairdb_blobstore::put_manifest(&mut w, blob, len, chunks)?;
        w.commit()?;
        // the blob has them now
        self.held = vec![held];
        Ok(())
    }

    /// Data that is for nothing is counted as such (`sizes.active`, by which automatic
    /// compaction goes), and left to compaction.
    fn end(&mut self, db: &Database, used: bool) -> Result<(), Error> {
        self.held.clear();
        if used || self.added == 0 {
            return Ok(());
        }
        let mut w = db.write_txn()?;
        let was = u64_be(w.get(META, STALE)?);
        w.put(META, STALE, &(was + self.added).to_be_bytes())?;
        w.commit()?;
        self.added = 0;
        Ok(())
    }
}

struct Local(Arc<Database>, Sink);

/// A database file of this process.
pub fn local(db: Arc<Database>) -> Box<dyn Destination> {
    Box::new(Local(db, Sink::default()))
}

impl Destination for Local {
    fn has(&mut self, blob: &BlobId) -> Result<bool, Error> {
        self.1.has(&self.0, blob)
    }

    fn chunks(&mut self, list: &[Chunk]) -> Result<(), Error> {
        self.1.chunks(&self.0, list)
    }

    fn finish(&mut self, blob: &BlobId, len: u64, chunks: &[[u8; 32]]) -> Result<(), Error> {
        self.1.finish(&self.0, blob, len, chunks)
    }

    fn end(&mut self, used: bool) -> Result<(), Error> {
        self.1.end(&self.0, used)
    }
}

/// The uploads another node has under way in a database file, by the ids it gave them: a
/// call of that node each time. One not heard of for an hour is forgotten (its node died),
/// and compaction removes its data.
#[derive(Default)]
pub(crate) struct Sessions(Mutex<HashMap<String, (Instant, Arc<Mutex<Sink>>)>>);

impl Sessions {
    fn map(&self) -> MutexGuard<'_, HashMap<String, (Instant, Arc<Mutex<Sink>>)>> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, (at, _)| at.elapsed() < crate::db::FRESH_FOR);
        m
    }

    /// Lets go of what those forgotten held.
    pub(crate) fn expire(&self) {
        drop(self.map());
    }

    /// `begin`: an id not known is a new upload; else one lost (the node was restarted, or
    /// closed the database, since), whose first chunks may be gone.
    fn sink(&self, id: &str, begin: bool) -> Result<Arc<Mutex<Sink>>, Error> {
        let mut m = self.map();
        if !begin && !m.contains_key(id) {
            return Err(Error::Unavailable("an upload this node does not know".into()));
        }
        let (at, sink) = m
            .entry(id.to_string())
            .or_insert_with(|| (Instant::now(), Default::default()));
        *at = Instant::now();
        Ok(sink.clone())
    }
}

fn of(sink: &Mutex<Sink>) -> MutexGuard<'_, Sink> {
    sink.lock().unwrap_or_else(|e| e.into_inner())
}

/// [`Destination`]'s calls, as another node makes them.
impl Database {
    pub fn upload_has(&self, upload: &str, blob: &BlobId) -> Result<bool, Error> {
        let sink = self.uploads().sink(upload, true)?;
        let there = of(&sink).has(self, blob);
        there
    }

    pub fn upload_chunks(&self, upload: &str, begin: bool, list: &[Chunk]) -> Result<(), Error> {
        let sink = self.uploads().sink(upload, begin)?;
        let done = of(&sink).chunks(self, list);
        done
    }

    pub fn upload_finish(&self, upload: &str, blob: &BlobId, len: u64, chunks: &[[u8; 32]]) -> Result<(), Error> {
        // (an empty one had no chunks)
        let sink = self.uploads().sink(upload, chunks.is_empty())?;
        let done = of(&sink).finish(self, blob, len, chunks);
        done
    }

    pub fn upload_end(&self, upload: &str, used: bool) -> Result<(), Error> {
        let sink = self.uploads().map().remove(upload);
        match sink {
            Some((_, sink)) => of(&sink).end(self, used),
            None => Ok(()),
        }
    }
}

/// The destinations of an upload; it is given up when they are dropped before the document
/// has it.
struct Sinks {
    list: Vec<Box<dyn Destination>>,
    /// Those that became unavailable.
    lost: Vec<Box<dyn Destination>>,
    used: AtomicBool,
}

impl Sinks {
    /// Does `f` in each, at once.
    fn each(&mut self, f: impl Fn(&mut dyn Destination) -> Result<(), Error> + Sync) -> Result<(), Error> {
        let f = &f;
        let done: Vec<Result<(), Error>> = match self.list.as_mut_slice() {
            [one] => vec![f(one.as_mut())],
            list => std::thread::scope(|s| {
                let all: Vec<_> = list.iter_mut().map(|d| s.spawn(move || f(d.as_mut()))).collect();
                all.into_iter()
                    .map(|j| j.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            }),
        };
        let mut unavailable = Error::Unavailable("no copy of the document's shard".into());
        for (i, r) in done.into_iter().enumerate().rev() {
            match r {
                Ok(()) => {}
                Err(e @ Error::Unavailable(_)) => {
                    self.lost.push(self.list.remove(i));
                    unavailable = e;
                }
                Err(e) => return Err(e),
            }
        }
        if self.list.is_empty() {
            return Err(unavailable);
        }
        Ok(())
    }
}

impl Drop for Sinks {
    fn drop(&mut self) {
        let used = self.used.load(Ordering::Acquire);
        let mut list = std::mem::take(&mut self.list);
        let mut lost = std::mem::take(&mut self.lost);
        // (elsewhere: this may be a thread that is not to wait for a writer, or a node)
        let end = move || {
            for d in &mut list {
                if let Err(e) = d.end(used) {
                    fairdb_log::error!("the end of an upload: {e}");
                }
            }
            for d in &mut lost {
                // (likely gone still: it forgets the upload by itself)
                let _ = d.end(false);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("upload".into()).spawn(end) {
            fairdb_log::error!("the end of an upload: {e}");
        }
    }
}

/// What the bytes that come are, and become.
enum Coding {
    AsIs,
    /// Of a compressible type: stored gzip-encoded.
    Encode(Box<flate2::write::GzEncoder<Vec<u8>>>),
    /// Encoded already: stored as they are, decoded to check and measure them. (What follows
    /// the end of the encoded data is let be, as [`crate::atts::resolve`] does.)
    Encoded(Box<flate2::write::GzDecoder<Count>>, bool),
}

#[derive(Default)]
struct Count(u64);

impl std::io::Write for Count {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0 += b.len() as u64;
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An attachment on its way in.
pub struct Upload {
    name: String,
    content_type: String,
    sinks: Sinks,
    coding: Coding,
    /// To be stored.
    pending: Vec<u8>,
    sha: Sha256,
    md5: Md5,
    chunks: Vec<[u8; 32]>,
    /// Bytes that came, and bytes stored.
    came: u64,
    stored: u64,
}

impl Upload {
    /// An attachment for a document of these database files (the copies of its shard).
    /// `encoded`: its bytes come gzip-encoded.
    pub fn new(
        to: Vec<Box<dyn Destination>>,
        name: &str,
        content_type: &str,
        encoded: bool,
        comp: &AttCompression,
    ) -> Upload {
        let coding = if encoded {
            Coding::Encoded(Box::new(flate2::write::GzDecoder::new(Count(0))), false)
        } else if comp.compressible(content_type) {
            Coding::Encode(Box::new(comp.encoder(Vec::new())))
        } else {
            Coding::AsIs
        };
        Upload::with(to, name, content_type, coding)
    }

    fn with(to: Vec<Box<dyn Destination>>, name: &str, content_type: &str, coding: Coding) -> Upload {
        Upload {
            name: name.to_string(),
            content_type: content_type.to_string(),
            sinks: Sinks {
                list: to,
                lost: Vec::new(),
                used: AtomicBool::new(false),
            },
            coding,
            pending: Vec::new(),
            sha: Sha256::new(),
            md5: Md5::new(),
            chunks: Vec::new(),
            came: 0,
            stored: 0,
        }
    }

    fn bad_gzip(&self) -> Error {
        Error::BadRequest(format!("Invalid gzip data for attachment {}", self.name))
    }

    /// The next bytes. Blocks while they are stored.
    pub fn write(&mut self, mut data: &[u8]) -> Result<(), Error> {
        self.came += data.len() as u64;
        match &mut self.coding {
            Coding::AsIs => self.pending.extend_from_slice(data),
            Coding::Encode(e) => {
                e.write_all(data).expect("writing to memory");
                self.pending.append(e.get_mut());
            }
            Coding::Encoded(d, ended) => {
                self.pending.extend_from_slice(data);
                while !*ended && !data.is_empty() {
                    match d.write(data) {
                        Ok(0) => *ended = true,
                        Ok(n) => data = &data[n..],
                        Err(_) => return Err(self.bad_gzip()),
                    }
                }
            }
        }
        while self.pending.len() >= BATCH {
            self.store(BATCH)?;
        }
        Ok(())
    }

    /// Stores the first `n` pending bytes.
    fn store(&mut self, n: usize) -> Result<(), Error> {
        let batch: Vec<&[u8]> = self.pending[..n].chunks(CHUNK).collect();
        let (sha, md5, bytes) = (&mut self.sha, &mut self.md5, &self.pending[..n]);
        let list: Vec<([u8; 32], Vec<u8>)> = std::thread::scope(|s| {
            s.spawn(|| sha.update(bytes));
            s.spawn(|| md5.update(bytes));
            fairdb_blobstore::par_map(&batch, |c| (BlobId::of(c).0, fairdb_blobstore::pack(c)))
        });
        self.sinks.each(|d| d.chunks(&list))?;
        self.chunks.extend(list.iter().map(|(id, _)| *id));
        self.stored += n as u64;
        self.pending.drain(..n);
        Ok(())
    }

    /// The end: what is left is stored, and the attachment made of it.
    pub fn finish(mut self) -> Result<Uploaded, Error> {
        let mut length = self.came;
        let coding = std::mem::replace(&mut self.coding, Coding::AsIs);
        let gzip = !matches!(coding, Coding::AsIs);
        match coding {
            Coding::AsIs => {}
            Coding::Encode(e) => {
                let rest = e.finish().expect("writing to memory");
                self.pending.extend_from_slice(&rest);
            }
            Coding::Encoded(d, _) => length = d.finish().map_err(|_| self.bad_gzip())?.0,
        }
        while !self.pending.is_empty() {
            self.store(self.pending.len().min(BATCH))?;
        }
        let blob = BlobId(self.sha.finalize().into());
        let (stored, chunks) = (self.stored, &self.chunks);
        self.sinks.each(|d| d.finish(&blob, stored, chunks))?;
        Ok(Uploaded {
            att: StoredAtt {
                name: self.name,
                content_type: self.content_type,
                revpos: 0,
                length,
                digest: self.md5.finalize().into(),
                blob,
                gzip,
                encoded_length: self.stored,
            },
            sinks: self.sinks,
        })
    }
}

/// An attachment stored, for a document to have: given up when dropped before
/// [`Uploaded::used`].
pub struct Uploaded {
    att: StoredAtt,
    sinks: Sinks,
}

impl Uploaded {
    /// A stored attachment brought to another database file, to be the same there: `read`
    /// gives a range of its bytes as they are stored. Nothing is read when it is there.
    pub fn copy(
        mut to: Box<dyn Destination>,
        a: &StoredAtt,
        read: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>, Error>,
    ) -> Result<Uploaded, Error> {
        let there = to.has(&a.blob)?;
        let mut up = Upload::with(vec![to], &a.name, &a.content_type, Coding::AsIs);
        if there {
            return Ok(Uploaded {
                att: a.clone(),
                sinks: up.sinks,
            });
        }
        let mut at = 0;
        while at < a.encoded_length {
            let end = (at + BATCH as u64).min(a.encoded_length);
            up.write(&read(at, end)?)?;
            at = end;
        }
        let up = up.finish()?;
        if up.att.blob != a.blob {
            return Err(Error::Corrupt(format!("attachment {} is not what was stored", a.name)));
        }
        Ok(Uploaded {
            att: a.clone(),
            sinks: up.sinks,
        })
    }

    /// The attachment, for a new revision (it takes that one's `revpos`).
    pub fn att(&self) -> crate::Att {
        crate::Att {
            revpos: None,
            ..self.att.to_att()
        }
    }

    /// A stored revision has it.
    pub fn used(&self) {
        self.sinks.used.store(true, Ordering::Release);
    }
}
