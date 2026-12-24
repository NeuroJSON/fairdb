//! Attachment data that compaction leaves alone, whether a stored revision uses it or not:
//! what a download is reading (piece by piece, each from a snapshot of its own, so that a
//! slow client does not keep the pages and log files of an old one).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use fairdb_blobstore::BlobId;

/// What is held in a database.
#[derive(Default)]
pub(crate) struct HeldSet {
    state: Mutex<State>,
    swept: Condvar,
}

#[derive(Default)]
struct State {
    /// How many hold each blob.
    blobs: HashMap<BlobId, usize>,
    /// Compaction has read what is held and is removing the rest: who comes now waits, and
    /// then finds the data there or gone, not going.
    /// (A count: one compaction may begin as another ends.)
    sweeping: usize,
}

impl HeldSet {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_empty(&self) -> bool {
        self.state().blobs.is_empty()
    }

    /// Holds a blob until the guard is dropped. It may be gone already: reading it tells.
    pub fn hold(self: &Arc<Self>, blob: BlobId) -> HeldBlob {
        let mut s = self.state();
        while s.sweeping > 0 {
            s = self.swept.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        *s.blobs.entry(blob).or_default() += 1;
        HeldBlob {
            set: self.clone(),
            blob,
        }
    }

    /// For compaction, once it has the write transaction: the blobs held, no more of them until
    /// the guard is dropped (after the commit).
    pub fn sweep(&self) -> (Vec<BlobId>, Sweeping<'_>) {
        let mut s = self.state();
        s.sweeping += 1;
        (s.blobs.keys().copied().collect(), Sweeping(self))
    }
}

pub(crate) struct Sweeping<'a>(&'a HeldSet);

impl Drop for Sweeping<'_> {
    fn drop(&mut self) {
        self.0.state().sweeping -= 1;
        self.0.swept.notify_all();
    }
}

/// A blob compaction leaves alone while this lives.
pub struct HeldBlob {
    set: Arc<HeldSet>,
    blob: BlobId,
}

impl Drop for HeldBlob {
    fn drop(&mut self) {
        let mut s = self.set.state();
        if let Some(n) = s.blobs.get_mut(&self.blob) {
            *n -= 1;
            if *n == 0 {
                s.blobs.remove(&self.blob);
            }
        }
    }
}
