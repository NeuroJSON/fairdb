//! Failing disk I/O on purpose, for tests: a full disk, a failing sync, a bad read. Every
//! store file's reads, writes, syncs and resizes (the B-tree's, through [`Backend`], and the
//! value log's) pass [`check`]; [`fail`] makes those of the files whose path contains a given
//! text fail. Off (one relaxed atomic load per operation) unless a test turns it on.
//!
//! The rules are process-wide: tests that set them run in a test binary of their own, or
//! name files no other test uses.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// A kind of operation on a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read,
    Write,
    Sync,
    SetLen,
}

struct Rule {
    path: String,
    ops: Vec<Op>,
    /// Operations that still succeed before the failures start.
    after: u64,
    /// Failures left (`u64::MAX`: until cleared).
    times: u64,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RULES: Mutex<Vec<Rule>> = Mutex::new(Vec::new());

/// From now on, the operations `ops` on files whose path contains `path` fail, after `after`
/// more of them succeed, `times` times (`u64::MAX`: until [`clear`]).
pub fn fail(path: &str, ops: &[Op], after: u64, times: u64) {
    let mut r = RULES.lock().unwrap_or_else(|e| e.into_inner());
    r.push(Rule {
        path: path.to_string(),
        ops: ops.to_vec(),
        after,
        times,
    });
    ACTIVE.store(true, Ordering::SeqCst);
}

/// Every operation succeeds again.
pub fn clear() {
    RULES.lock().unwrap_or_else(|e| e.into_inner()).clear();
    ACTIVE.store(false, Ordering::SeqCst);
}

/// The error a failing operation gets: the one a full disk gives, as near as the platform has.
fn injected(op: Op) -> std::io::Error {
    std::io::Error::other(format!("{op:?} failed (injected fault: no space left on device)"))
}

/// Whether this operation on this file is to fail.
pub(crate) fn check(path: &Path, op: Op) -> std::io::Result<()> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut rules = RULES.lock().unwrap_or_else(|e| e.into_inner());
    let p = path.to_string_lossy();
    for r in rules.iter_mut() {
        if r.times == 0 || !r.ops.contains(&op) || !p.contains(r.path.as_str()) {
            continue;
        }
        if r.after > 0 {
            r.after -= 1;
            continue;
        }
        if r.times != u64::MAX {
            r.times -= 1;
        }
        return Err(injected(op));
    }
    Ok(())
}

/// redb's file backend with [`check`] before each operation, which also notes any I/O error
/// in `broken` (redb takes no more transactions after one, until the file is opened again).
#[derive(Debug)]
pub(crate) struct Backend {
    inner: redb::backends::FileBackend,
    path: PathBuf,
    broken: std::sync::Arc<AtomicBool>,
}

impl Backend {
    pub fn open(path: &Path, broken: std::sync::Arc<AtomicBool>) -> std::io::Result<Backend> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Ok(Backend {
            inner: redb::backends::FileBackend::new(file),
            path: path.to_path_buf(),
            broken,
        })
    }

    /// The fault check, then the operation; an error of either marks the store broken.
    fn run<T>(&self, op: Op, f: impl FnOnce() -> Result<T, redb::BackendError>) -> Result<T, redb::BackendError> {
        let r = check(&self.path, op).map_err(redb::BackendError::Io).and_then(|()| f());
        if r.is_err() {
            self.broken.store(true, Ordering::SeqCst);
        }
        r
    }
}

use std::ops::Bound;

impl redb::StorageBackend for Backend {
    fn len(&self) -> Result<u64, redb::BackendError> {
        self.inner.len()
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), redb::BackendError> {
        self.run(Op::Read, || self.inner.read(offset, out))
    }

    fn set_len(&self, len: u64) -> Result<(), redb::BackendError> {
        self.run(Op::SetLen, || self.inner.set_len(len))
    }

    fn sync_data(&self) -> Result<(), redb::BackendError> {
        self.run(Op::Sync, || self.inner.sync_data())
    }

    fn write(&self, offset: u64, data: &[u8]) -> Result<(), redb::BackendError> {
        self.run(Op::Write, || self.inner.write(offset, data))
    }

    fn close(&self) -> Result<(), redb::BackendError> {
        self.inner.close()
    }

    fn try_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<bool, redb::BackendError> {
        self.inner.try_lock_range(start, end)
    }

    fn try_lock_shared_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<bool, redb::BackendError> {
        self.inner.try_lock_shared_range(start, end)
    }

    fn lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), redb::BackendError> {
        self.inner.lock_range(start, end)
    }

    fn lock_shared_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), redb::BackendError> {
        self.inner.lock_shared_range(start, end)
    }

    fn unlock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<(), redb::BackendError> {
        self.inner.unlock_range(start, end)
    }

    fn query_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> Result<bool, redb::BackendError> {
        self.inner.query_lock_range(start, end)
    }
}
