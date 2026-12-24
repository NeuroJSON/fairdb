//! Attachment data that compaction leaves alone, whether a stored revision uses it or not:
//! what a download is reading (piece by piece, each from a snapshot of its own, so that a
//! slow client does not keep the pages and log files of an old one), and what an upload has
//! stored ahead of its document.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use fairdb_blobstore::BlobId;

/// What is held in a database.
#[derive(Default)]
pub(crate) struct HeldSet {
    state: Mutex<State>,
    swept: Condvar,
}

/// How many hold each.
#[derive(Default)]
struct State {
    blobs: HashMap<BlobId, usize>,
    /// Chunks whose blob is not stored yet.
    chunks: HashMap<[u8; 32], usize>,
    /// Compaction has read what is held and is removing the rest: who comes now waits, and
    /// then finds the data there or gone, not going.
    /// (A count: one compaction may begin as another ends.)
    sweeping: usize,
}

fn less<K: Hash + Eq>(m: &mut HashMap<K, usize>, k: &K) {
    if let Some(n) = m.get_mut(k) {
        *n -= 1;
        if *n == 0 {
            m.remove(k);
        }
    }
}

impl HeldSet {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_empty(&self) -> bool {
        let s = self.state();
        s.blobs.is_empty() && s.chunks.is_empty()
    }

    /// Holds data until the guard is dropped, whether it is there, is still to come, or is
    /// gone already: reading it tells. Not to be called within a write transaction, which a
    /// compaction this waits for may have.
    pub fn hold(self: &Arc<Self>, blobs: &[BlobId], chunks: &[[u8; 32]]) -> HeldData {
        let mut s = self.state();
        while s.sweeping > 0 {
            s = self.swept.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        for b in blobs {
            *s.blobs.entry(*b).or_default() += 1;
        }
        for c in chunks {
            *s.chunks.entry(*c).or_default() += 1;
        }
        HeldData {
            set: self.clone(),
            blobs: blobs.to_vec(),
            chunks: chunks.to_vec(),
        }
    }

    /// For compaction, once it has the write transaction: the blobs and chunks held, no more
    /// of them until the guard is dropped (after the commit).
    pub fn sweep(&self) -> (Vec<BlobId>, HashSet<[u8; 32]>, Sweeping<'_>) {
        let mut s = self.state();
        s.sweeping += 1;
        let blobs = s.blobs.keys().copied().collect();
        let chunks = s.chunks.keys().copied().collect();
        (blobs, chunks, Sweeping(self))
    }
}

pub(crate) struct Sweeping<'a>(&'a HeldSet);

impl Drop for Sweeping<'_> {
    fn drop(&mut self) {
        self.0.state().sweeping -= 1;
        self.0.swept.notify_all();
    }
}

/// Data compaction leaves alone while this lives.
pub struct HeldData {
    set: Arc<HeldSet>,
    blobs: Vec<BlobId>,
    chunks: Vec<[u8; 32]>,
}

impl Drop for HeldData {
    fn drop(&mut self) {
        let mut s = self.set.state();
        for b in &self.blobs {
            less(&mut s.blobs, b);
        }
        for c in &self.chunks {
            less(&mut s.chunks, c);
        }
    }
}
