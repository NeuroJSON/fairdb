//! `couch_auth_lockout`: repeated password failures lock a name out, per client address.
//!
//! `[chttpd_auth_lockout]`, as CouchDB reads it: `mode` (`enforce`, `warn` or `off`),
//! `threshold` failures (5) within `max_lifetime` ms (300000, from the first failure) lock
//! out the name, from that address, with that salt (a new password starts afresh), and
//! `max_objects` (10000) pairs are tracked at most. FairDB's own `ip_threshold` (0, off)
//! locks out an address that many failures reach over all the names it tried (one password
//! tried against many names).
//!
//! The address is the connection's peer, or, from a trusted proxy, the last address in
//! `X-Forwarded-For` that is not one: `[chttpd] trusted_proxies` lists them (addresses or
//! `address/bits`, comma-separated; `none` for no proxy); unset, they are loopback and
//! private addresses, as mochiweb (CouchDB's web server) trusts.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Instant;

use crate::util::{ApiError, Req};
use crate::Couch;

/// Failures of one key since the first.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    count: u32,
    since: Instant,
}

/// The tracked keys.
#[derive(Default)]
pub(crate) struct Lockouts(HashMap<String, Entry>);

const MESSAGE: &str = "Account is temporarily locked due to multiple authentication failures";

struct Settings {
    mode: String,
    threshold: u32,
    life_ms: u128,
    max_objects: usize,
    ip_threshold: u32,
}

fn settings(couch: &Couch) -> Settings {
    let get = |k: &str| crate::node::setting(couch, "chttpd_auth_lockout", k);
    let num = |k: &str, d: u64| get(k).and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(d);
    Settings {
        mode: get("mode").map_or_else(|| "enforce".into(), |m| m.trim().to_string()),
        threshold: num("threshold", 5) as u32,
        life_ms: num("max_lifetime", 300_000) as u128,
        max_objects: num("max_objects", 10_000).max(1) as usize,
        ip_threshold: num("ip_threshold", 0) as u32,
    }
}

/// The keys a failure counts against, each with its threshold.
fn keys(s: &Settings, ip: &str, name: &str, salt: &str) -> Vec<(String, u32)> {
    let mut k = vec![(format!("{ip}\0{name}\0{salt}"), s.threshold)];
    if s.ip_threshold > 0 && !ip.is_empty() {
        k.push((format!("\u{1}{ip}"), s.ip_threshold));
    }
    k
}

/// The client address of a request as text ("" when it has none: a request made inside the
/// server).
fn ip_text(couch: &Couch, req: &Req) -> String {
    client_ip(couch, req).map(|a| a.to_string()).unwrap_or_default()
}

/// A 403 when `name` (with `salt`) is locked out from the request's address (`enforce`),
/// a logged warning instead (`warn`).
pub(crate) fn check(couch: &Couch, req: &Req, name: &str, salt: &str) -> Result<(), ApiError> {
    let s = settings(couch);
    if s.mode != "enforce" && s.mode != "warn" {
        return Ok(());
    }
    let ip = ip_text(couch, req);
    let mut g = couch.lockouts.lock().unwrap_or_else(|e| e.into_inner());
    for (key, threshold) in keys(&s, &ip, name, salt) {
        let Some(e) = g.0.get(&key).copied() else { continue };
        if e.since.elapsed().as_millis() > s.life_ms {
            g.0.remove(&key);
            continue;
        }
        if e.count >= threshold {
            if s.mode == "enforce" {
                drop(g);
                crate::audit::login(couch, req, name, 403);
                return Err(ApiError::new(403, "forbidden", MESSAGE));
            }
            fairdb_log::warning!("couch_auth_lockout: authentication failure threshold reached for {name} from {ip}");
        }
    }
    Ok(())
}

/// Counts a failed password of `name` (with `salt`) from the request's address.
pub(crate) fn failed(couch: &Couch, req: &Req, name: &str, salt: &str) {
    crate::audit::login(couch, req, name, 401);
    let s = settings(couch);
    if s.mode != "enforce" && s.mode != "warn" {
        return;
    }
    let ip = ip_text(couch, req);
    let mut g = couch.lockouts.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    for (key, _) in keys(&s, &ip, name, salt) {
        if !g.0.contains_key(&key) && g.0.len() >= s.max_objects {
            g.make_room(&s, now);
        }
        let e = g.0.entry(key).or_insert(Entry { count: 0, since: now });
        if now.duration_since(e.since).as_millis() > s.life_ms {
            *e = Entry { count: 0, since: now };
        }
        e.count = e.count.saturating_add(1);
    }
}

impl Lockouts {
    /// Room for one more key: the expired ones go, then the oldest of those not locked out,
    /// and only then the oldest locked out (never all of them: a flood of names does not
    /// reset the counts of the others).
    fn make_room(&mut self, s: &Settings, now: Instant) {
        self.0
            .retain(|_, e| now.duration_since(e.since).as_millis() <= s.life_ms);
        while self.0.len() >= s.max_objects {
            let locked = |k: &str, e: &Entry| {
                e.count
                    >= if k.starts_with('\u{1}') {
                        s.ip_threshold
                    } else {
                        s.threshold
                    }
            };
            let Some(victim) = self
                .0
                .iter()
                .min_by_key(|(k, e)| (locked(k, e), e.since))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.0.remove(&victim);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len()
    }
}

/// A trusted proxy rule: an address and how many leading bits must match.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Net(IpAddr, u8);

impl Net {
    fn parse(t: &str) -> Option<Net> {
        let (a, bits) = match t.split_once('/') {
            Some((a, b)) => (a.trim().parse::<IpAddr>().ok()?, Some(b.trim().parse::<u8>().ok()?)),
            None => (t.trim().parse::<IpAddr>().ok()?, None),
        };
        let a = canonical(a);
        let max = if a.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(max);
        (bits <= max).then_some(Net(a, bits))
    }

    fn contains(&self, ip: IpAddr) -> bool {
        // the bits past the prefix shifted out: what is left must be equal
        match (self.0, canonical(ip)) {
            (IpAddr::V4(n), IpAddr::V4(a)) => self.1 == 0 || (u32::from(n) ^ u32::from(a)) >> (32 - self.1 as u32) == 0,
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                self.1 == 0 || (u128::from(n) ^ u128::from(a)) >> (128 - self.1 as u32) == 0
            }
            _ => false,
        }
    }
}

/// IPv4 addresses mapped into IPv6 (`::ffff:a.b.c.d`) as IPv4.
fn canonical(a: IpAddr) -> IpAddr {
    a.to_canonical()
}

/// mochiweb's trusted peers: loopback and private addresses.
const DEFAULT_TRUSTED: &[&str] = &[
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "::1",
    "fc00::/7",
];

fn trusted(couch: &Couch) -> Vec<Net> {
    match crate::node::setting(couch, "chttpd", "trusted_proxies") {
        None => DEFAULT_TRUSTED.iter().filter_map(|t| Net::parse(t)).collect(),
        Some(v) if v.trim() == "none" => Vec::new(),
        Some(v) => v.split(',').filter_map(Net::parse).collect(),
    }
}

/// The client's address: the peer, or from a trusted proxy the last `X-Forwarded-For`
/// address that is not a trusted proxy.
pub(crate) fn client_ip(couch: &Couch, req: &Req) -> Option<IpAddr> {
    let peer = canonical(req.peer?);
    let nets = trusted(couch);
    let is_trusted = |a: IpAddr| nets.iter().any(|n| n.contains(a));
    if !is_trusted(peer) {
        return Some(peer);
    }
    let mut client = peer;
    let hops: Vec<&str> = req
        .headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .collect();
    for hop in hops.iter().rev() {
        let Ok(a) = hop.trim().parse::<IpAddr>() else { break };
        client = canonical(a);
        if !is_trusted(client) {
            break;
        }
    }
    Some(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nets() {
        let n = Net::parse("10.0.0.0/8").unwrap();
        assert!(n.contains("10.1.2.3".parse().unwrap()));
        assert!(n.contains("::ffff:10.1.2.3".parse().unwrap()));
        assert!(!n.contains("11.0.0.1".parse().unwrap()));
        let one = Net::parse("192.0.2.7").unwrap();
        assert!(one.contains("192.0.2.7".parse().unwrap()));
        assert!(!one.contains("192.0.2.8".parse().unwrap()));
        let all = Net::parse("0.0.0.0/0").unwrap();
        assert!(all.contains("8.8.8.8".parse().unwrap()));
        let v6 = Net::parse("fc00::/7").unwrap();
        assert!(v6.contains("fd12::1".parse().unwrap()));
        assert!(!v6.contains("2001:db8::1".parse().unwrap()));
        assert!(!v6.contains("10.0.0.1".parse().unwrap()));
        assert_eq!(Net::parse("10.0.0.0/33"), None);
        assert_eq!(Net::parse("nonsense"), None);
    }

    #[test]
    fn room_keeps_the_newest() {
        let mut l = Lockouts::default();
        let t0 = Instant::now();
        for i in 0..5u64 {
            l.0.insert(
                format!("k{i}"),
                Entry {
                    count: 3,
                    since: t0 + std::time::Duration::from_millis(i),
                },
            );
        }
        let mut s = Settings {
            mode: "enforce".into(),
            threshold: 3,
            life_ms: 300_000,
            max_objects: 5,
            ip_threshold: 0,
        };
        // one not locked out: it goes first, though it is the newest
        l.0.insert(
            "fresh".into(),
            Entry {
                count: 1,
                since: t0 + std::time::Duration::from_millis(9),
            },
        );
        l.make_room(&s, t0 + std::time::Duration::from_millis(10));
        assert_eq!(l.len(), 4);
        assert!(!l.0.contains_key("fresh"));
        // then the oldest locked out
        l.0.insert(
            "k5".into(),
            Entry {
                count: 3,
                since: t0 + std::time::Duration::from_millis(5),
            },
        );
        l.make_room(&s, t0 + std::time::Duration::from_millis(10));
        assert_eq!(l.len(), 4);
        assert!(!l.0.contains_key("k0"));
        assert!(l.0.contains_key("k4"));
        // expired ones go first, whatever else
        s.life_ms = 0;
        l.make_room(&s, t0 + std::time::Duration::from_millis(100));
        assert_eq!(l.len(), 0);
    }
}
