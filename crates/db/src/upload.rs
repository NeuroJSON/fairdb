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

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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

/// An upload's data in one database file.
struct Sink {
    db: Arc<Database>,
    held: Vec<crate::HeldData>,
    /// Bytes this upload added.
    added: u64,
    unsynced: u64,
}

impl Sink {
    fn chunks(&mut self, list: &[([u8; 32], Vec<u8>)]) -> Result<(), Error> {
        let ids: Vec<[u8; 32]> = list.iter().map(|(id, _)| *id).collect();
        // before they are looked for: what is there now stays
        self.held.push(self.db.held().hold(&[], &ids));
        let bytes: u64 = list.iter().map(|(_, p)| p.len() as u64).sum();
        self.unsynced += bytes;
        let sync = self.unsynced >= SYNC_EVERY;
        let mut w = self.db.write_txn()?;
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

    fn finish(&mut self, blob: &BlobId, len: u64, chunks: &[[u8; 32]]) -> Result<(), Error> {
        let held = self.db.held().hold(&[*blob], &[]);
        let mut w = self.db.write_txn()?;
        w.set_durable(false)?;
        fairdb_blobstore::put_manifest(&mut w, blob, len, chunks)?;
        w.commit()?;
        // the blob has them now
        self.held = vec![held];
        Ok(())
    }

    /// The data is for nothing: counted as such (`sizes.active`, by which automatic compaction
    /// goes), and left to compaction.
    fn abandon(&mut self) -> Result<(), Error> {
        self.held.clear();
        if self.added == 0 {
            return Ok(());
        }
        let mut w = self.db.write_txn()?;
        let was = u64_be(w.get(META, STALE)?);
        w.put(META, STALE, &(was + self.added).to_be_bytes())?;
        w.commit()?;
        self.added = 0;
        Ok(())
    }
}

/// The database files an upload goes to; given up when dropped before the document has it.
struct Sinks {
    list: Vec<Sink>,
    used: AtomicBool,
}

impl Drop for Sinks {
    fn drop(&mut self) {
        if self.used.load(Ordering::Acquire) {
            return;
        }
        let mut list = std::mem::take(&mut self.list);
        // (elsewhere: this may be a thread that is not to wait for a writer)
        let give_up = move || {
            for s in &mut list {
                if let Err(e) = s.abandon() {
                    eprintln!("[error] an upload given up: {e}");
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("upload".into()).spawn(give_up) {
            eprintln!("[error] an upload given up: {e}");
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
        dbs: Vec<Arc<Database>>,
        name: &str,
        content_type: &str,
        encoded: bool,
        comp: &AttCompression,
    ) -> Upload {
        let sink = |db| Sink {
            db,
            held: Vec::new(),
            added: 0,
            unsynced: 0,
        };
        Upload {
            name: name.to_string(),
            content_type: content_type.to_string(),
            sinks: Sinks {
                list: dbs.into_iter().map(sink).collect(),
                used: AtomicBool::new(false),
            },
            coding: if encoded {
                Coding::Encoded(Box::new(flate2::write::GzDecoder::new(Count(0))), false)
            } else if comp.compressible(content_type) {
                Coding::Encode(Box::new(comp.encoder(Vec::new())))
            } else {
                Coding::AsIs
            },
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
        for sink in &mut self.sinks.list {
            sink.chunks(&list)?;
        }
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
        for s in &mut self.sinks.list {
            s.finish(&blob, self.stored, &self.chunks)?;
        }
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
    /// The attachment, for a new revision (it takes that one's `revpos`).
    pub fn att(&self) -> crate::Att {
        crate::Att {
            revpos: None,
            ..self.att.to_att()
        }
    }

    /// Whether the data is in this open database file.
    pub fn is_in(&self, db: &Database) -> bool {
        self.sinks.list.iter().any(|s| s.db.instance() == db.instance())
    }

    /// A stored revision has it.
    pub fn used(&self) {
        self.sinks.used.store(true, Ordering::Release);
    }
}
