//! The memory for page caches, one budget for all the store files a process has open.
//!
//! redb keeps a cache per file, of a size fixed when the file is opened (1 GiB unless told
//! otherwise): with many files open, nothing bounded their sum. Each file now gets a share of
//! one budget as it is opened, an eighth of what is left, so the first files get the most and
//! later ones still find some; it goes back when the file is closed. A share is a limit, not
//! an allocation: a small file never fills it.
//!
//! A file gets [`MIN_SHARE`] even when the budget is spent (less makes view builds several
//! times slower), so the sum passes the budget by at most that much per file. Shares can be
//! small because a page missing here is most often in the operating system's file cache.
//! Values in the value log (large ones, attachments) do not come through this cache.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// The least a file gets.
pub const MIN_SHARE: usize = 1 << 20;
/// The budget unless [`configure`] sets another.
pub const DEFAULT_TOTAL: usize = 1 << 30;
/// The most one file gets, unless [`configure`] sets another.
pub const DEFAULT_PER_FILE: usize = 64 << 20;

struct State {
    total: usize,
    per_file: usize,
    granted: usize,
    files: usize,
}

struct Budget(Mutex<State>);

static BUDGET: Budget = Budget::new(DEFAULT_TOTAL, DEFAULT_PER_FILE);

/// The budget and what is given out of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub total: usize,
    pub per_file: usize,
    /// The sum of the open files' shares (their limits: the memory in use is less).
    pub granted: usize,
    /// The files that have a share.
    pub files: usize,
}

/// Sets the budget and the most one file gets, for the files opened from now on (those open
/// keep their shares).
pub fn configure(total: usize, per_file: usize) {
    let mut s = BUDGET.state();
    s.total = total;
    s.per_file = per_file;
}

/// The process's budget now.
pub fn usage() -> Usage {
    BUDGET.usage()
}

/// A share of the process's budget, for a file about to be opened.
pub(crate) fn share() -> Share {
    BUDGET.share()
}

impl Budget {
    const fn new(total: usize, per_file: usize) -> Budget {
        Budget(Mutex::new(State {
            total,
            per_file,
            granted: 0,
            files: 0,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn usage(&self) -> Usage {
        let s = self.state();
        Usage {
            total: s.total,
            per_file: s.per_file,
            granted: s.granted,
            files: s.files,
        }
    }

    fn share(&'static self) -> Share {
        let mut s = self.state();
        let left = s.total.saturating_sub(s.granted);
        let bytes = (left / 8).min(s.per_file).max(MIN_SHARE);
        s.granted += bytes;
        s.files += 1;
        Share { budget: self, bytes }
    }
}

/// A file's share, given back when dropped.
pub(crate) struct Share {
    budget: &'static Budget,
    bytes: usize,
}

impl Share {
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        let mut s = self.budget.state();
        s.granted -= self.bytes;
        s.files -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1 << 20;

    fn budget(total: usize, per_file: usize) -> &'static Budget {
        Box::leak(Box::new(Budget::new(total, per_file)))
    }

    #[test]
    fn shares_stay_within_the_budget() {
        let b = budget(1024 * MB, 64 * MB);
        let mut held = Vec::new();
        for _ in 0..1000 {
            let above = held.iter().filter(|s: &&Share| s.bytes() > MIN_SHARE).count();
            let s = b.share();
            assert!((MIN_SHARE..=64 * MB).contains(&s.bytes()));
            held.push(s);
            // past the budget only by the least shares
            assert!(b.usage().granted <= 1024 * MB + (held.len() - above) * MIN_SHARE);
        }
        assert_eq!(held[0].bytes(), 64 * MB);
        assert_eq!(held[999].bytes(), MIN_SHARE);
        assert!(b.usage().granted < 2048 * MB);
        assert_eq!(b.usage().files, 1000);
        // all of it comes back
        held.clear();
        assert_eq!((b.usage().granted, b.usage().files), (0, 0));
        assert_eq!(b.share().bytes(), 64 * MB);
    }

    #[test]
    fn small_and_changed_budgets() {
        let b = budget(0, 0);
        let a = b.share();
        assert_eq!(a.bytes(), MIN_SHARE);
        // a budget made smaller than what is out leaves the least
        b.state().total = 80 * MB;
        b.state().per_file = 1024 * MB;
        let c = b.share();
        assert_eq!(c.bytes(), (80 * MB - MIN_SHARE) / 8);
        b.state().total = MB;
        assert_eq!(b.share().bytes(), MIN_SHARE);
        drop((a, c));
        assert_eq!((b.usage().granted, b.usage().files), (0, 0));
    }
}
