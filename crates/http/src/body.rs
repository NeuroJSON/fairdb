//! Reading request bodies, which are held in memory whole: once the client is known, within
//! a size limit, a budget over every request, and a time without progress.
//!
//! - `[chttpd] max_http_request_size`: the most one body may be (413).
//! - `[chttpd] max_request_memory` (FairDB): the most the bodies being read and answered may
//!   hold together, bytes or `N%` of the memory the process may use (a quarter of it, at most
//!   2 GiB); past it a request is a 503. Clients without credentials share a quarter of it,
//!   the others the rest, so the first cannot keep out the second. The first [`FREE`] bytes
//!   of a body are not counted, so that logins and small documents still pass then; and one
//!   large body of a client with credentials, alone, may be as long as
//!   `max_http_request_size` lets it.
//! - `[chttpd] body_timeout` (FairDB; seconds, 60): a body of which less than [`PROGRESS`]
//!   bytes came in that time, and that has not ended, is a 408.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use http_body_util::BodyExt;

use crate::couch::Couch;
use crate::util::ApiError;

/// Bytes of each body the budget does not count.
const FREE: u64 = 64 << 10;
/// What a client has to send in each `body_timeout`.
const PROGRESS: u64 = 4 << 10;
/// What is still read of a refused request's body, so that its client reads the answer
/// rather than a reset connection.
const DRAIN: u64 = 1 << 20;
const DRAIN_TIME: Duration = Duration::from_secs(2);

/// Bytes of bodies in memory: of clients with credentials, and without.
#[derive(Default)]
pub(crate) struct InMemory {
    known: AtomicU64,
    anonymous: AtomicU64,
}

/// A body's share of the budget, given back when dropped.
pub(crate) struct Held {
    counts: Arc<InMemory>,
    bytes: u64,
    anonymous: bool,
}

impl Held {
    fn new(counts: Arc<InMemory>, anonymous: bool) -> Held {
        Held {
            counts,
            bytes: 0,
            anonymous,
        }
    }

    /// Counts the body as `total` bytes long; false when that is over the budget.
    fn grow(&mut self, total: u64, budget: u64) -> bool {
        let more = total.saturating_sub(FREE).saturating_sub(self.bytes);
        if more == 0 {
            return true;
        }
        let mine = self.bytes;
        let most = if self.anonymous {
            budget / 4
        } else {
            budget - budget / 4
        };
        // renamed to `try_update` in a Rust newer than the workspace's rust-version
        #[allow(deprecated)]
        let taken = self
            .count()
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                let alone = !self.anonymous && n == mine;
                n.checked_add(more).filter(|t| *t <= most || alone)
            })
            .is_ok();
        if taken {
            self.bytes += more;
        }
        taken
    }

    fn count(&self) -> &AtomicU64 {
        if self.anonymous {
            &self.counts.anonymous
        } else {
            &self.counts.known
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.count().fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

fn too_large() -> ApiError {
    ApiError::new(413, "too_large", "the request entity is too large")
}

/// How a body is read.
pub(crate) struct Limits {
    /// The most bytes it may have.
    pub max: u64,
    /// Whether the client gave no credentials.
    pub anonymous: bool,
}

/// The whole body, and its share of the budget (to keep while the body is used). On an error
/// some of what is left of it is read and dropped.
pub(crate) async fn read(couch: &Couch, mut body: Body, l: Limits) -> Result<(Bytes, Held), ApiError> {
    let r = read_inner(couch, &mut body, &l).await;
    if r.as_ref().is_err_and(|e| e.status != 408) {
        drain(body).await;
    }
    r
}

async fn read_inner(couch: &Couch, body: &mut Body, l: &Limits) -> Result<(Bytes, Held), ApiError> {
    let mut held = Held::new(couch.bodies.clone(), l.anonymous);
    // what it says it is, before any of it is read
    let said = axum::body::HttpBody::size_hint(body).lower();
    if said > l.max {
        return Err(too_large());
    }
    let hot = crate::node::hot(couch);
    let mut pace = Pace::new(hot.body_timeout);
    let mut first = Bytes::new();
    let mut rest: Vec<u8> = Vec::new();
    while let Some(data) = pace.next(body, l.max).await? {
        let total = pace.total;
        if !held.grow(total, hot.request_memory) {
            return Err(over_budget());
        }
        if rest.is_empty() {
            if first.is_empty() {
                first = data;
                continue;
            }
            // room for what it said it is, once it is seen to be sent
            let room = if total > FREE { said.max(total) } else { total };
            rest.try_reserve_exact(room as usize)
                .map_err(|_| ApiError::new(503, "service_unavailable", "out of memory"))?;
            rest.extend_from_slice(&std::mem::take(&mut first));
        }
        rest.extend_from_slice(&data);
    }
    Ok((if rest.is_empty() { first } else { rest.into() }, held))
}

fn over_budget() -> ApiError {
    ApiError::new(
        503,
        "service_unavailable",
        "too many large requests at once ([chttpd] max_request_memory); try again later",
    )
}

/// A body's data as it comes, which is to go on coming.
struct Pace {
    window: Duration,
    deadline: tokio::time::Instant,
    /// Bytes that had come by the last deadline.
    mark: u64,
    total: u64,
}

impl Pace {
    fn new(window: Duration) -> Pace {
        Pace {
            window,
            deadline: tokio::time::Instant::now() + window,
            mark: 0,
            total: 0,
        }
    }

    /// The next data, `None` at the end; an error past `max` bytes, or when it stalls.
    async fn next(&mut self, body: &mut Body, max: u64) -> Result<Option<Bytes>, ApiError> {
        loop {
            let frame = match tokio::time::timeout_at(self.deadline, body.frame()).await {
                Ok(None) => return Ok(None),
                Ok(Some(f)) => f.map_err(|_| ApiError::bad_request("the request's body ended early"))?,
                Err(_) if self.total - self.mark >= PROGRESS => {
                    self.mark = self.total;
                    self.deadline = tokio::time::Instant::now() + self.window;
                    continue;
                }
                Err(_) => {
                    return Err(ApiError::new(
                        408,
                        "request_timeout",
                        "the request's body stopped coming",
                    ))
                }
            };
            let Ok(data) = frame.into_data() else { continue };
            self.total += data.len() as u64;
            if self.total > max {
                return Err(too_large());
            }
            return Ok(Some(data));
        }
    }
}

/// A body read a piece at a time, not kept whole.
pub(crate) struct Reader {
    body: Body,
    pace: Pace,
    max: u64,
    held: Held,
    budget: u64,
}

impl Reader {
    pub fn new(couch: &Couch, body: Body, max: u64, anonymous: bool) -> Reader {
        let hot = crate::node::hot(couch);
        Reader {
            body,
            pace: Pace::new(hot.body_timeout),
            max,
            held: Held::new(couch.bodies.clone(), anonymous),
            budget: hot.request_memory,
        }
    }

    /// How long the body says it is (0: it does not).
    pub fn said(&self) -> u64 {
        axum::body::HttpBody::size_hint(&self.body).lower()
    }

    pub async fn next(&mut self) -> Result<Option<Bytes>, ApiError> {
        if self.pace.total == 0 && self.said() > self.max {
            return Err(too_large());
        }
        // (a window that ended while the data before was being stored is not the client's
        // fault: what has come since is looked at first)
        self.pace.next(&mut self.body, self.max).await
    }

    /// Counts `bytes` in memory for this request, in the budget of all.
    pub fn hold(&mut self, bytes: u64) -> Result<(), ApiError> {
        if self.held.grow(bytes, self.budget) {
            Ok(())
        } else {
            Err(over_budget())
        }
    }

    /// The end of the reading: on an error some of what is left is read and dropped.
    pub async fn end(self, r: Result<(), ApiError>) -> Result<Held, ApiError> {
        match r {
            Ok(()) => Ok(self.held),
            Err(e) => {
                if e.status != 408 {
                    drain(self.body).await;
                }
                Err(e)
            }
        }
    }
}

/// Reads and drops what is left of a refused request's body: up to [`DRAIN`] bytes, for up
/// to [`DRAIN_TIME`].
pub(crate) async fn drain(mut body: Body) {
    if axum::body::HttpBody::size_hint(&body).lower() > DRAIN {
        return;
    }
    let _ = tokio::time::timeout(DRAIN_TIME, async {
        let mut n = 0u64;
        while let Some(Ok(f)) = body.frame().await {
            n += f.data_ref().map_or(0, |d| d.len() as u64);
            if n > DRAIN {
                return;
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget() {
        let c = Arc::new(InMemory::default());
        let budget = 8 * FREE;
        let mut anon = Held::new(c.clone(), true);
        // the first bytes are free; then a quarter of the budget
        assert!(anon.grow(FREE, 0));
        assert!(anon.grow(3 * FREE, budget));
        assert!(!anon.grow(3 * FREE + 1, budget));
        let mut other = Held::new(c.clone(), true);
        assert!(other.grow(FREE, budget));
        assert!(!other.grow(FREE + 1, budget));
        // those with credentials have the rest
        let mut known = Held::new(c.clone(), false);
        let mut second = Held::new(c.clone(), false);
        assert!(known.grow(6 * FREE, budget));
        assert!(second.grow(2 * FREE, budget));
        assert!(!second.grow(2 * FREE + 1, budget));
        assert!(!known.grow(6 * FREE + 1, budget));
        drop(second);
        // one alone may be larger than all of it
        assert!(known.grow(99 * FREE, budget));
        assert!(!Held::new(c.clone(), false).grow(FREE + 1, budget));
        drop(anon);
        assert!(other.grow(3 * FREE, budget));
        drop((known, other));
        assert_eq!(c.known.load(Ordering::Acquire), 0);
        assert_eq!(c.anonymous.load(Ordering::Acquire), 0);
    }
}
