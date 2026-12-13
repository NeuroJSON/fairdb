//! Crash recovery: the server is killed (SIGKILL) at random moments while writers update
//! documents (large bodies that go to the value log, attachments, deletions), compactions
//! run and indexes build; after each restart every acknowledged write must be there, and
//! the database's listings, changes, view and Mango index must agree with each other.
//!
//! `CRASH_ROUNDS=200 CRASH_DOCS=100 CRASH_SEED=7 cargo test -p loungedb --test crash -- --nocapture` soaks.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

const DB: &str = "crash";
const WRITERS: usize = 4;

/// Documents per writer (`CRASH_DOCS`, 6 by default).
fn docs_per_writer() -> u64 {
    std::env::var("CRASH_DOCS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6)
}

/// xorshift64*: the same seed makes the same documents and kill times.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// What version `n` of document `id` holds.
fn pad_len(id: &str, n: u64) -> usize {
    let h = id
        .bytes()
        .fold(n.wrapping_mul(31), |h, b| h.wrapping_mul(131) ^ b as u64);
    // small bodies (in the B-tree) and large ones (in the value log)
    [10, 300, 5000, 20000][(h % 4) as usize] + (h % 97) as usize
}

fn has_att(n: u64) -> bool {
    n.is_multiple_of(3)
}

fn att_bytes(id: &str, n: u64) -> Vec<u8> {
    let mut r = Rng(n.wrapping_add(1) ^ id.bytes().fold(7, |h, b| h * 33 + b as u64));
    let len = 1000 + r.below(150_000) as usize;
    (0..len).map(|_| r.next() as u8).collect()
}

fn deleted_at(n: u64) -> bool {
    n % 7 == 6
}

struct Resp {
    status: u16,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// One request on its own connection; `None` when the server is gone.
fn request(addr: &str, method: &str, path: &str, body: &[u8]) -> Option<Resp> {
    let mut s = TcpStream::connect(addr).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(120))).ok()?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Basic YWRtOnB3\r\n\
         Accept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).ok()?;
    s.write_all(body).ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    let mut body = raw[end + 4..].to_vec();
    if head.contains("transfer-encoding: chunked") {
        let mut out = Vec::new();
        let mut at = 0;
        loop {
            let eol = at + body[at..].windows(2).position(|w| w == b"\r\n")?;
            let n = usize::from_str_radix(std::str::from_utf8(&body[at..eol]).ok()?.trim(), 16).ok()?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(body.get(eol + 2..eol + 2 + n)?);
            at = eol + 4 + n;
        }
        body = out;
    }
    Some(Resp { status, body })
}

fn must(addr: &str, method: &str, path: &str, body: &[u8]) -> Resp {
    request(addr, method, path, body).unwrap_or_else(|| panic!("no answer to {method} {path}"))
}

/// The server, killed when the test ends (a failing one too).
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path) -> (Server, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args([
            "--data",
            dir.to_str().unwrap(),
            "--bind",
            "127.0.0.1:0",
            "--admin",
            "adm:pw",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    err.read_line(&mut line).unwrap();
    let addr = line
        .split("http://")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .unwrap_or_else(|| panic!("no address in {line:?}"))
        .to_string();
    // keep reading stderr so the server never blocks on a full pipe
    std::thread::spawn(move || {
        let mut sink = String::new();
        while err.read_line(&mut sink).map(|n| n > 0).unwrap_or(false) {
            sink.clear();
        }
    });
    (Server(child), addr)
}

/// A document as the model knows it: its last acknowledged version, and the one being written
/// when the server died (which may or may not have been committed).
#[derive(Clone, Debug, Default)]
struct Known {
    /// version number, revision, deleted
    acked: Option<(u64, String, bool)>,
    pending: Option<(u64, bool)>,
}

/// Writes versions of a writer's documents until the server stops answering.
fn writer(addr: String, w: usize, seed: u64, model: Arc<Mutex<BTreeMap<String, Known>>>, stop: Arc<AtomicBool>) {
    let mut r = Rng(seed ^ ((w as u64 + 1) * 0x9E37_79B9));
    let docs = docs_per_writer();
    while !stop.load(Ordering::Relaxed) {
        let id = format!("w{w}-{}", r.below(docs));
        let known = model.lock().unwrap().get(&id).cloned().unwrap_or_default();
        let (n, rev, was_deleted) = match &known.acked {
            Some((n, rev, d)) => (n + 1, Some(rev.clone()), *d),
            None => (0, None, false),
        };
        let delete = deleted_at(n) && rev.is_some() && !was_deleted;
        model.lock().unwrap().entry(id.clone()).or_default().pending = Some((n, delete));
        let resp = if delete {
            request(&addr, "DELETE", &format!("/{DB}/{id}?rev={}", rev.unwrap()), b"")
        } else {
            let mut doc = json!({"_id": id, "n": n, "pad": "x".repeat(pad_len(&id, n))});
            if let (Some(rev), false) = (&rev, was_deleted) {
                doc["_rev"] = json!(rev);
            }
            if has_att(n) {
                doc["_attachments"] = json!({"a": {"content_type": "application/octet-stream",
                    "data": base64(&att_bytes(&id, n))}});
            }
            request(&addr, "PUT", &format!("/{DB}/{id}"), doc.to_string().as_bytes())
        };
        let Some(resp) = resp else { return };
        if resp.status == 0 || resp.body.is_empty() {
            return;
        }
        let v = resp.json();
        assert!(
            resp.status == 200 || resp.status == 201,
            "{id} v{n}: {} {v}",
            resp.status
        );
        let mut m = model.lock().unwrap();
        let k = m.get_mut(&id).unwrap();
        k.acked = Some((n, v["rev"].as_str().unwrap().to_string(), delete));
        k.pending = None;
    }
}

/// Sets the model from what the restarted server holds, after checking that it is the last
/// acknowledged version or the one in flight; checks bodies and attachments.
fn reconcile(addr: &str, model: &mut BTreeMap<String, Known>) {
    for (id, k) in model.iter_mut() {
        let resp = must(addr, "GET", &format!("/{DB}/{id}?attachments=true&revs=true"), b"");
        let now = match resp.status {
            200 => {
                let d = resp.json();
                let n = d["n"].as_u64().unwrap();
                assert_eq!(d["pad"].as_str().unwrap().len(), pad_len(id, n), "{id} v{n}: body");
                match d["_attachments"]["a"]["data"].as_str() {
                    Some(data) => {
                        assert!(has_att(n), "{id} v{n}: an attachment it should not have");
                        assert_eq!(data, base64(&att_bytes(id, n)), "{id} v{n}: attachment");
                    }
                    None => assert!(!has_att(n), "{id} v{n}: attachment missing"),
                }
                Some((n, d["_rev"].as_str().unwrap().to_string(), false))
            }
            404 => {
                // deleted (or never written): the deleted revision's history says which
                let r = must(addr, "GET", &format!("/{DB}/_all_docs?keys=[\"{id}\"]"), b"").json();
                let row = &r["rows"][0];
                if row["value"]["deleted"] == json!(true) {
                    // the version before the deletion is known; the deletion is n + 1 of it
                    let rev = row["value"]["rev"].as_str().unwrap().to_string();
                    let prev = match (&k.acked, &k.pending) {
                        (Some((n, r, true)), _) if *r == rev => *n,
                        (_, Some((n, true))) => *n,
                        other => panic!("{id}: deleted as {rev}, model {other:?}"),
                    };
                    Some((prev, rev, true))
                } else {
                    None
                }
            }
            s => panic!("{id}: {s} {}", String::from_utf8_lossy(&resp.body)),
        };
        match (&k.acked, &k.pending, &now) {
            (a, _, n) if a.as_ref().map(|a| (a.0, a.2)) == n.as_ref().map(|n| (n.0, n.2)) => {
                if let (Some(a), Some(n)) = (a, n) {
                    assert_eq!(a.1, n.1, "{id}: acknowledged revision replaced");
                }
            }
            (_, Some((pn, pd)), Some((n, _, d))) if pn == n && pd == d => {}
            (a, p, n) => panic!("{id}: lost an acknowledged write: acked {a:?}, pending {p:?}, now {n:?}"),
        }
        k.acked = now;
        k.pending = None;
    }
}

/// Fails with the entries only one of the lists has.
fn same<T: Ord + Clone + std::fmt::Debug>(got: &[T], want: &[T], what: &str) {
    if got != want {
        let extra: Vec<&T> = got.iter().filter(|x| !want.contains(x)).collect();
        let missing: Vec<&T> = want.iter().filter(|x| !got.contains(x)).collect();
        let dup = got.len() - got.iter().collect::<std::collections::BTreeSet<_>>().len();
        panic!("{what}: extra {extra:?}, missing {missing:?}, {dup} duplicates");
    }
}

/// The listings, changes feed, view and Mango index agree with the model.
fn consistent(addr: &str, model: &BTreeMap<String, Known>) {
    let live: BTreeMap<&String, (u64, &String)> = model
        .iter()
        .filter_map(|(id, k)| match &k.acked {
            Some((n, rev, false)) => Some((id, (*n, rev))),
            _ => None,
        })
        .collect();
    let info = must(addr, "GET", &format!("/{DB}"), b"").json();
    // with the three design documents
    assert_eq!(info["doc_count"], json!(live.len() + 3), "doc_count: {info}");
    let all = must(
        addr,
        "GET",
        &format!("/{DB}/_all_docs?startkey=\"w\"&endkey=\"w\\ufff0\""),
        b"",
    )
    .json();
    let listed: Vec<(String, String)> = all["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap().into(),
                r["value"]["rev"].as_str().unwrap().into(),
            )
        })
        .collect();
    let want: Vec<(String, String)> = live
        .iter()
        .map(|(id, (_, rev))| ((*id).clone(), (*rev).clone()))
        .collect();
    same(&listed, &want, "_all_docs");
    // every document once in _changes, with its winning revision
    let ch = must(addr, "GET", &format!("/{DB}/_changes"), b"").json();
    let mut seen = BTreeMap::new();
    for row in ch["results"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap().to_string();
        assert!(seen.insert(id.clone(), row.clone()).is_none(), "{id} twice in _changes");
    }
    for (id, k) in model {
        if let Some((_, rev, deleted)) = &k.acked {
            let row = seen.get(id).unwrap_or_else(|| panic!("{id} not in _changes"));
            assert_eq!(row["changes"][0]["rev"].as_str().unwrap(), rev, "{id} in _changes");
            assert_eq!(row["deleted"] == json!(true), *deleted, "{id} deleted in _changes");
        }
    }
    let seq = info["update_seq"].as_str().unwrap().to_string();
    assert_eq!(ch["last_seq"].as_str().unwrap(), seq, "last_seq and update_seq");
    // the view: one row per live document, keyed by its version
    let v = must(addr, "GET", &format!("/{DB}/_design/v/_view/n?reduce=false"), b"").json();
    let mut rows: Vec<(String, u64)> = v["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("view: {v}"))
        .iter()
        .map(|r| (r["id"].as_str().unwrap().into(), r["key"].as_u64().unwrap()))
        .collect();
    rows.sort();
    let want: Vec<(String, u64)> = live.iter().map(|(id, (n, _))| ((*id).clone(), *n)).collect();
    same(&rows, &want, "view rows");
    let red = must(addr, "GET", &format!("/{DB}/_design/v/_view/n"), b"").json();
    let count = red["rows"].get(0).map(|r| r["value"].as_u64().unwrap()).unwrap_or(0);
    assert_eq!(count, live.len() as u64, "view _count");
    // the Mango index
    let f = must(
        addr,
        "POST",
        &format!("/{DB}/_find"),
        br#"{"selector": {"n": {"$gte": 0}}, "fields": ["_id", "n"], "use_index": "by-n", "limit": 100000}"#,
    )
    .json();
    let mut found: Vec<(String, u64)> = f["docs"]
        .as_array()
        .unwrap_or_else(|| panic!("_find: {f}"))
        .iter()
        .map(|d| (d["_id"].as_str().unwrap().into(), d["n"].as_u64().unwrap()))
        .collect();
    found.sort();
    same(&found, &want, "_find through the index");
    // the text (search) index: every live document once, in pages of its bookmarks
    let mut found = Vec::new();
    let mut bookmark = String::new();
    loop {
        let q = json!({"selector": {"n": {"$gte": 0}}, "fields": ["_id", "n"], "use_index": ["t", "by-n-text"],
            "limit": 200, "bookmark": bookmark});
        let f = must(addr, "POST", &format!("/{DB}/_find"), q.to_string().as_bytes()).json();
        let docs = f["docs"].as_array().unwrap_or_else(|| panic!("text _find: {f}"));
        if docs.is_empty() {
            break;
        }
        found.extend(
            docs.iter()
                .map(|d| (d["_id"].as_str().unwrap().to_string(), d["n"].as_u64().unwrap())),
        );
        bookmark = f["bookmark"].as_str().unwrap().to_string();
    }
    found.sort();
    same(&found, &want, "_find through the text index");
}

/// Background work while the writers write: compactions and index updates.
fn churn(addr: String, seed: u64, stop: Arc<AtomicBool>) {
    let mut r = Rng(seed ^ 0xC0FFEE);
    while !stop.load(Ordering::Relaxed) {
        let ok = match r.below(5) {
            0 => request(&addr, "POST", &format!("/{DB}/_compact"), b""),
            1 => request(&addr, "POST", &format!("/{DB}/_compact/v"), b""),
            2 => request(&addr, "GET", &format!("/{DB}/_design/v/_view/n?limit=1"), b""),
            3 => request(
                &addr,
                "POST",
                &format!("/{DB}/_find"),
                br#"{"selector": {"n": 3}, "use_index": ["t", "by-n-text"], "limit": 1}"#,
            ),
            _ => request(
                &addr,
                "POST",
                &format!("/{DB}/_find"),
                br#"{"selector": {"n": 3}, "limit": 1}"#,
            ),
        };
        if ok.is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(r.below(50)));
    }
}

#[test]
fn acknowledged_writes_survive_kills() {
    let rounds: u64 = std::env::var("CRASH_ROUNDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);
    let seed: u64 = std::env::var("CRASH_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5EED);
    let dir = std::env::temp_dir().join(format!("lounge-crash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut child, addr) = start(&dir);
    assert_eq!(must(&addr, "PUT", &format!("/{DB}"), b"").status, 201);
    let ddoc = json!({"views": {"n": {"map": "function (d) { if (typeof d.n == 'number') emit(d.n, null); }",
        "reduce": "_count"}}});
    assert_eq!(
        must(&addr, "PUT", &format!("/{DB}/_design/v"), ddoc.to_string().as_bytes()).status,
        201
    );
    let ix = br#"{"index": {"fields": ["n"]}, "name": "by-n", "ddoc": "m", "type": "json"}"#;
    assert_eq!(must(&addr, "POST", &format!("/{DB}/_index"), ix).status, 200);
    let ix = br#"{"index": {"fields": [{"name": "n", "type": "number"}]}, "name": "by-n-text", "ddoc": "t", "type": "text"}"#;
    assert_eq!(must(&addr, "POST", &format!("/{DB}/_index"), ix).status, 200);
    let model = Arc::new(Mutex::new(BTreeMap::new()));
    let mut r = Rng(seed);
    let mut addr = addr;
    for round in 0..rounds {
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads: Vec<_> = (0..WRITERS)
            .map(|w| {
                let (a, m, s) = (addr.clone(), model.clone(), stop.clone());
                let seed = seed ^ round.wrapping_mul(0x1000_0001);
                std::thread::spawn(move || writer(a, w, seed, m, s))
            })
            .collect();
        let (a, s) = (addr.clone(), stop.clone());
        let churn_seed = seed ^ round;
        threads.push(std::thread::spawn(move || churn(a, churn_seed, s)));
        std::thread::sleep(Duration::from_millis(100 + r.below(900)));
        drop(child);
        stop.store(true, Ordering::Relaxed);
        for t in threads {
            t.join().unwrap();
        }
        (child, addr) = start(&dir);
        let mut m = model.lock().unwrap();
        let writes: usize = m.values().filter(|k| k.acked.is_some()).count();
        reconcile(&addr, &mut m);
        consistent(&addr, &m);
        eprintln!("round {round}: {writes} documents checked");
    }
    // the database still takes writes, and a compaction keeps everything
    let mut m = model.lock().unwrap();
    assert_eq!(must(&addr, "PUT", &format!("/{DB}/after"), br#"{"v": 1}"#).status, 201);
    assert_eq!(must(&addr, "POST", &format!("/{DB}/_compact"), b"").status, 202);
    for _ in 0..600 {
        let info = must(&addr, "GET", &format!("/{DB}"), b"").json();
        if info["compact_running"] == json!(false) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    reconcile(&addr, &mut m);
    drop(child);
    std::fs::remove_dir_all(&dir).unwrap();
}
