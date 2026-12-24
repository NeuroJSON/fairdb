//! The same work on several shards, copies of one, or parts of a batch, at once.
//!
//! Each piece runs on a thread of its own next to the caller's, when that pays: always for
//! work that waits (a commit, another node: [`Cost::Wait`]); for work that computes, when it
//! is long and processors are idle. A server with many requests under way has them busy with
//! those, and each request then does its pieces in turn.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What a piece of work is expected to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    /// Likely less than a thread takes to start: the first pieces are done in turn, and the
    /// rest at once only if those took long.
    Small,
    Large,
    /// Mostly waiting, for a disk or another node.
    Wait,
}

/// How long pieces expected to be small are done in turn: some thread starts.
const TURN: Duration = Duration::from_millis(1);
/// Documents are walked recursively, some nested deep: as the server's own threads.
const STACK: usize = 64 << 20;

/// Threads at work here, the callers' own included: those that compute, and those that wait.
static COMPUTING: AtomicUsize = AtomicUsize::new(0);
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// The processors.
fn processors() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::thread::available_parallelism().map_or(4, |n| n.get()))
}

/// A caller at work, and the threads it was given to help.
struct Crew {
    of: &'static AtomicUsize,
    most: usize,
    helpers: usize,
}

impl Crew {
    fn new(cost: Cost) -> Crew {
        // half the processors compute here: the other requests, and the clients on this
        // machine, have the rest
        let (of, most) = match cost {
            Cost::Wait => (&WAITING, 8 * processors()),
            _ => (&COMPUTING, processors() / 2),
        };
        of.fetch_add(1, Ordering::AcqRel);
        Crew { of, most, helpers: 0 }
    }

    /// Up to `want` threads to help, as many as may be had.
    fn grow(&mut self, want: usize) {
        // (a loop: fetch_update is deprecated in newer Rust, its successor not in older)
        let mut busy = self.of.load(Ordering::Acquire);
        loop {
            let n = want.min(self.most.saturating_sub(busy));
            match self
                .of
                .compare_exchange_weak(busy, busy + n, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    self.helpers += n;
                    return;
                }
                Err(now) => busy = now,
            }
        }
    }
}

impl Drop for Crew {
    fn drop(&mut self) {
        self.of.fetch_sub(self.helpers + 1, Ordering::AcqRel);
    }
}

/// `f` of each item, the answers in the items' order; or an error, the first in that order
/// of those there were (some items may then not have been done).
pub fn each<T: Send, U: Send, E: Send>(
    items: Vec<T>,
    cost: Cost,
    f: impl Fn(T) -> Result<U, E> + Sync,
) -> Result<Vec<U>, E> {
    let n = items.len();
    let mut out = Vec::with_capacity(n);
    let mut items = items.into_iter();
    let mut crew = Crew::new(cost);
    if cost == Cost::Small || n < 2 {
        let t0 = Instant::now();
        while out.len() + 1 >= n || t0.elapsed() < TURN {
            match items.next() {
                Some(x) => out.push(f(x)?),
                None => return Ok(out),
            }
        }
    }
    let rest: Vec<Mutex<Option<T>>> = items.map(|x| Mutex::new(Some(x))).collect();
    crew.grow(rest.len() - 1);
    if crew.helpers == 0 {
        for x in rest {
            let x = x.into_inner().unwrap_or_else(|e| e.into_inner()).expect("not taken");
            out.push(f(x)?);
        }
        return Ok(out);
    }
    let done: Vec<Mutex<Option<Result<U, E>>>> = rest.iter().map(|_| Mutex::new(None)).collect();
    let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let work = || {
        while !failed.load(Ordering::Acquire) {
            let i = next.fetch_add(1, Ordering::AcqRel);
            let Some(slot) = rest.get(i) else { return };
            let x = slot
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .expect("taken once");
            let r = f(x);
            if r.is_err() {
                failed.store(true, Ordering::Release);
            }
            *done[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        }
    };
    std::thread::scope(|s| {
        for _ in 0..crew.helpers {
            // (none to be had: those there are do it)
            let _ = std::thread::Builder::new()
                .name("shards".into())
                .stack_size(STACK)
                .spawn_scoped(s, work);
        }
        work();
    });
    // items are begun in order: before one not done there is an error
    for r in done {
        match r.into_inner().unwrap_or_else(|e| e.into_inner()) {
            Some(r) => out.push(r?),
            None => unreachable!("an item was left without an error before it"),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_in_order() {
        for cost in [Cost::Small, Cost::Large, Cost::Wait] {
            for n in 0..20u64 {
                let slow = |x: u64| {
                    std::thread::sleep(Duration::from_micros((x * 7919) % 500));
                    Ok::<_, ()>(x * 2)
                };
                let got = each((0..n).collect(), cost, slow).unwrap();
                assert_eq!(got, (0..n).map(|x| x * 2).collect::<Vec<_>>());
            }
        }
        // (other tests have theirs)
        let t0 = Instant::now();
        while COMPUTING.load(Ordering::SeqCst) > 0 {
            assert!(t0.elapsed() < Duration::from_secs(20), "threads never given back");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_first_error_is_given() {
        for cost in [Cost::Small, Cost::Large, Cost::Wait] {
            let r = each((0..16).collect(), cost, |x: u32| {
                std::thread::sleep(Duration::from_micros(300));
                if x >= 5 {
                    Err(x)
                } else {
                    Ok(x)
                }
            });
            assert!(matches!(r, Err(5)), "{r:?}");
        }
    }

    #[test]
    fn waits_are_at_once() {
        let t0 = Instant::now();
        let wait = |_| {
            std::thread::sleep(Duration::from_millis(100));
            Ok::<_, ()>(())
        };
        each((0..4).collect::<Vec<u8>>(), Cost::Wait, wait).unwrap();
        assert!(t0.elapsed() < Duration::from_millis(350), "{:?}", t0.elapsed());
    }

    #[test]
    #[should_panic]
    fn a_panic_is_not_lost() {
        let _ = each((0..4).collect::<Vec<u8>>(), Cost::Large, |x| {
            std::thread::sleep(Duration::from_millis(20));
            assert!(x == 0, "no");
            Ok::<_, ()>(())
        });
    }
}
