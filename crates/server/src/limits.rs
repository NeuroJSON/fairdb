//! How many connections are served at once.
//!
//! `[chttpd] server_options`'s `{max, N}`, as CouchDB's web server takes it (65536 there): at
//! the limit no more connections are accepted until one closes, and new clients wait in the
//! kernel's queue. Unset, it is 65536 or what the open-file limit leaves after a reserve for
//! database and index files, whichever is lower; the soft open-file limit is raised toward the
//! hard one first. `[chttpd] max_connections_per_ip` (FairDB's own, 0 = off) closes a new
//! connection from an address that already has that many; loopback addresses are never
//! limited, so that FairBird and local tools always get in.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// CouchDB's default `max`.
const COUCH_MAX: u64 = 65536;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Connections at once.
    pub max: usize,
    /// Connections at once from one address (0: no limit).
    pub per_ip: usize,
}

/// The `max` of an Erlang option list such as `[{recbuf, undefined}, {max, 4096}]`.
fn server_options_max(v: &str) -> Option<u64> {
    let i = v.find("{max")?;
    let rest = v[i + 4..].trim_start().strip_prefix(',')?;
    let end = rest.find('}')?;
    rest[..end].trim().parse().ok()
}

/// The open files a reserve leaves for connections: a quarter of the limit, at least 128 and
/// at most 1024 files kept for databases, indexes and logs.
fn connections_for(open_files: u64) -> u64 {
    let reserve = (open_files / 4).clamp(128, 1024);
    open_files.saturating_sub(reserve).max(16)
}

impl Limits {
    /// The limits the ini files give, with `open_files` the process may have.
    pub fn from_ini(ini: &[(String, String, String)], open_files: Option<u64>) -> Result<Limits, String> {
        let last = |k: &str| {
            ini.iter()
                .rev()
                .find(|(s, key, _)| s == "chttpd" && key == k)
                .map(|(_, _, v)| v.trim())
        };
        let max = match last("server_options").and_then(server_options_max) {
            Some(0) => return Err("[chttpd] server_options: {max, 0} would accept no connection".into()),
            Some(n) => n,
            None => open_files.map_or(COUCH_MAX, |n| connections_for(n).min(COUCH_MAX)),
        };
        let per_ip = match last("max_connections_per_ip") {
            None | Some("") => 0,
            Some(v) => v
                .parse::<u64>()
                .map_err(|_| format!("[chttpd] max_connections_per_ip: not a number: {v}"))?,
        };
        Ok(Limits {
            max: max as usize,
            per_ip: per_ip as usize,
        })
    }
}

/// The soft limit on open files, raised toward the hard limit first (to what CouchDB's
/// default needs and a reserve); `None` where it cannot be read.
pub fn open_files() -> Option<u64> {
    #[cfg(unix)]
    {
        use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
        let r = getrlimit(Resource::Nofile);
        // None: unlimited
        let Some(cur) = r.current else { return Some(u64::MAX) };
        let want = COUCH_MAX + 1024;
        if cur < want {
            let to = r.maximum.map_or(want, |m| m.min(want));
            let raised = |n: u64| {
                setrlimit(
                    Resource::Nofile,
                    Rlimit {
                        current: Some(n),
                        maximum: r.maximum,
                    },
                )
            };
            // macOS refuses more than OPEN_MAX whatever the hard limit says
            if to > cur && raised(to).is_err() && to > 10240 {
                let _ = raised(10240.max(cur));
            }
        }
        Some(getrlimit(Resource::Nofile).current.unwrap_or(u64::MAX))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Admits connections within the limits.
pub struct Gate {
    slots: Arc<Semaphore>,
    per_ip: usize,
    by_ip: Mutex<HashMap<IpAddr, usize>>,
}

/// A connection's place: its slot and its address's count, given back when dropped.
pub struct Admitted {
    _slot: OwnedSemaphorePermit,
    ip: Option<(Arc<Gate>, IpAddr)>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        if let Some((gate, ip)) = self.ip.take() {
            let mut m = gate.by_ip.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = m.get_mut(&ip) {
                *n -= 1;
                if *n == 0 {
                    m.remove(&ip);
                }
            }
        }
    }
}

impl Gate {
    pub fn new(l: Limits) -> Arc<Gate> {
        Arc::new(Gate {
            slots: Arc::new(Semaphore::new(l.max.min(Semaphore::MAX_PERMITS))),
            per_ip: l.per_ip,
            by_ip: Mutex::new(HashMap::new()),
        })
    }

    /// A free slot (waits while every one is taken).
    pub async fn slot(&self) -> OwnedSemaphorePermit {
        self.slots
            .clone()
            .acquire_owned()
            .await
            .expect("the semaphore is never closed")
    }

    /// The connection from `ip` in `slot`, or `None` when its address has its most.
    pub fn admit(self: &Arc<Self>, slot: OwnedSemaphorePermit, ip: IpAddr) -> Option<Admitted> {
        let ip = ip.to_canonical();
        if self.per_ip == 0 || ip.is_loopback() {
            return Some(Admitted { _slot: slot, ip: None });
        }
        let mut m = self.by_ip.lock().unwrap_or_else(|e| e.into_inner());
        let n = m.entry(ip).or_insert(0);
        if *n >= self.per_ip {
            return None;
        }
        *n += 1;
        Some(Admitted {
            _slot: slot,
            ip: Some((self.clone(), ip)),
        })
    }

    #[cfg(test)]
    fn free(&self) -> usize {
        self.slots.available_permits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ini(pairs: &[(&str, &str)]) -> Vec<(String, String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ("chttpd".to_string(), k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn settings() {
        assert_eq!(
            server_options_max("[{recbuf, undefined}, {acceptor_pool_size, 32}, {max, 4096}]"),
            Some(4096)
        );
        assert_eq!(server_options_max("[{max,7}]"), Some(7));
        assert_eq!(server_options_max("[{backlog, 128}]"), None);
        let l = |p: &[(&str, &str)], files| Limits::from_ini(&ini(p), files);
        assert_eq!(l(&[], None).unwrap(), Limits { max: 65536, per_ip: 0 });
        assert_eq!(l(&[], Some(1024)).unwrap().max, 768);
        assert_eq!(l(&[], Some(1_048_576)).unwrap().max, 65536);
        assert_eq!(l(&[], Some(256)).unwrap().max, 128);
        assert_eq!(
            l(
                &[("server_options", "[{max, 10}]"), ("max_connections_per_ip", "3")],
                Some(1024)
            )
            .unwrap(),
            Limits { max: 10, per_ip: 3 }
        );
        assert!(l(&[("server_options", "[{max, 0}]")], None).is_err());
        assert!(l(&[("max_connections_per_ip", "many")], None).is_err());
    }

    #[tokio::test]
    async fn per_address() {
        let g = Gate::new(Limits { max: 4, per_ip: 2 });
        let far: IpAddr = "203.0.113.5".parse().unwrap();
        let a = g.admit(g.slot().await, far).unwrap();
        let _b = g.admit(g.slot().await, far).unwrap();
        assert!(g.admit(g.slot().await, far).is_none());
        // the refused one gave its slot back
        assert_eq!(g.free(), 2);
        // loopback is never limited
        let me: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let _c = g.admit(g.slot().await, me).unwrap();
        let _d = g.admit(g.slot().await, me).unwrap();
        assert_eq!(g.free(), 0);
        drop(a);
        assert_eq!(g.free(), 1);
        assert!(g.admit(g.slot().await, far).is_some());
    }
}
