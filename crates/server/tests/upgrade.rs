//! Data directories written by earlier releases, kept in
//! `fixtures/upgrade/<version>.tar.gz`: this server opens each, answers from it what the release that wrote it answered, takes writes
//! and compacts it.
//!
//! A release adds its own, made by the code that is tagged (its files are never changed
//! afterwards; a layout that changes without a migration fails here):
//!
//! ```sh
//! cargo test -p fairdb --test upgrade -- --ignored make_the_fixture
//! ```

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};

struct Server {
    child: Child,
    url: String,
    http: reqwest::blocking::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Without an admin on the command line: the one in the directory's `local.ini` counts.
    fn start(data: &Path, admin: Option<&str>) -> Server {
        let mut c = Command::new(env!("CARGO_BIN_EXE_fairdb"));
        c.arg("--data").arg(data).args(["--bind", "127.0.0.1:0"]);
        if let Some(a) = admin {
            c.args(["--admin", a]);
        }
        let mut child = c
            .env_remove("FAIRDB_ADMINS")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let mut seen = String::new();
        let addr = loop {
            let mut line = String::new();
            if err.read_line(&mut line).unwrap() == 0 {
                panic!("the server did not start: {seen}");
            }
            if let Some(r) = line.split("http://").nth(1) {
                break r.split_whitespace().next().unwrap().to_string();
            }
            seen += &line;
        };
        std::thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap();
        Server {
            child,
            url: format!("http://{addr}"),
            http,
        }
    }

    fn send(&self, method: &str, path: &str, ct: &str, body: Vec<u8>) -> (u16, Vec<u8>) {
        let r = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.url))
            .basic_auth("adm", Some("pw"))
            .header("content-type", ct)
            .header("accept", "application/json")
            .body(body)
            .send()
            .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        (r.status().as_u16(), r.bytes().unwrap().to_vec())
    }

    fn ok(&self, method: &str, path: &str, body: &Value) -> Value {
        let b = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let (s, b) = self.send(method, path, "application/json", b);
        let text = String::from_utf8_lossy(&b);
        assert!((200..300).contains(&s), "{method} {path}: {s} {text}");
        serde_json::from_slice(&b).unwrap_or_else(|_| panic!("{method} {path}: {text}"))
    }

    /// The answer to one of [`questions`], without what differs from one time to the next.
    fn answer(&self, q: &Value) -> Value {
        let body = &q["body"];
        let b = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let (s, b) = self.send(
            q["method"].as_str().unwrap(),
            q["path"].as_str().unwrap(),
            "application/json",
            b,
        );
        assert_eq!(s, 200, "{q}: {}", String::from_utf8_lossy(&b));
        match serde_json::from_slice::<Value>(&b) {
            Ok(mut v) => {
                settle(&mut v);
                // read again, as the kept ones are: a float may change in its last digit
                serde_json::from_str(&v.to_string()).unwrap()
            }
            Err(_) => json!({"bytes": b.len(), "fnv": format!("{:016x}", fnv(&b))}),
        }
    }
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| {
        (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Leaves out sizes on the disk, search scores, and what tells of the server and not of the data.
fn settle(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for k in [
                "order",
                "bookmark",
                "update_latency",
                "sizes",
                "data_size",
                "disk_size",
                "instance_start_time",
                "compact_running",
                "fairdb_format",
            ] {
                o.remove(k);
            }
            o.values_mut().for_each(settle);
        }
        Value::Array(a) => a.iter_mut().for_each(settle),
        _ => {}
    }
}

/// Bytes that do not compress, the same every time.
fn noise(n: usize, mut x: u64) -> Vec<u8> {
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

const DDOC: &str = "function(doc) { if (doc.n !== undefined) emit([doc.kind, doc.n], doc.n); }";

/// The 27 tiles of a 12x12x12 array of uint32, compressed: x*10000 + y*100 + z.
fn tiles() -> Vec<String> {
    (0..27u32)
        .map(|t| {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            for i in 0..64 {
                let (x, y) = (t / 9 * 4 + i / 16, t / 3 % 3 * 4 + i / 4 % 4);
                let v = x * 10_000 + y * 100 + t % 3 * 4 + i % 4;
                z.write_all(&v.to_le_bytes()).unwrap();
            }
            base64::engine::general_purpose::STANDARD.encode(z.finish().unwrap())
        })
        .collect()
}

/// Everything a data directory can hold: one of each.
fn fill(s: &Server) {
    // on one shard and on several
    for (db, q) in [("one", 1), ("four", 4)] {
        s.ok("PUT", &format!("/{db}?q={q}"), &Value::Null);
        let docs: Vec<Value> = (0..60)
            .map(|i| {
                let (kind, word) = [("a", "scan"), ("b", "volume"), ("c", "atlas")][i % 3];
                json!({"_id": format!("doc-{i:03}"), "n": i, "f": i as f64 / 7.0, "kind": kind,
                    "title": format!("the {word} of brain number {i}"), "text": "é✓ ".repeat(i * 20),
                    "deep": {"list": [1, null, true, {"x": i}], "big": 9_007_199_254_740_993_i64}})
            })
            .collect();
        s.ok("POST", &format!("/{db}/_bulk_docs"), &json!({"docs": docs}));
        // edited, deleted, in conflict (a deleted branch too), a revision tree with a gap
        let mut d = s.ok("GET", &format!("/{db}/doc-001"), &Value::Null);
        for n in 101..104 {
            d["n"] = json!(n);
            d["_rev"] = s.ok("PUT", &format!("/{db}/doc-001"), &d)["rev"].clone();
        }
        let d = s.ok("GET", &format!("/{db}/doc-002"), &Value::Null);
        s.ok(
            "DELETE",
            &format!("/{db}/doc-002?rev={}", d["_rev"].as_str().unwrap()),
            &Value::Null,
        );
        let ids = |c: &str| json!({"start": 3, "ids": [c.repeat(32), "a".repeat(32)]});
        s.ok(
            "POST",
            &format!("/{db}/_bulk_docs"),
            &json!({"new_edits": false, "docs": [
            {"_id": "fork", "_revisions": ids("b"), "side": "b"}, {"_id": "fork", "_revisions": ids("c"), "side": "c"},
            {"_id": "fork", "_revisions": ids("d"), "_deleted": true}]}),
        );
        // attachments: small, gzipped, and large (in the value log)
        let atts = [
            ("a.bin", "x/y", noise(300, 1)),
            ("t.txt", "text/plain", "a line\n".repeat(900).into_bytes()),
            ("large.bin", "x/y", noise(100_000, 2)),
        ];
        let mut rev = String::new();
        for (name, ct, data) in atts {
            let (st, b) = s.send("PUT", &format!("/{db}/atts/{name}{rev}"), ct, data);
            assert_eq!(st, 201);
            let v: Value = serde_json::from_slice(&b).unwrap();
            rev = format!("?rev={}", v["rev"].as_str().unwrap());
        }
        // an N-D array stored in tiles, and a large plain document
        s.ok(
            "PUT",
            &format!("/{db}/volume"),
            &json!({"kind": "vol", "vol": {"_ArrayType_": "uint32", "_ArraySize_": [12, 12, 12],
                "_ArrayChunks_": [4, 4, 4], "_ArrayZipType_": "zlib", "_ArrayZipData_": tiles()}}),
        );
        s.ok(
            "PUT",
            &format!("/{db}/folder%2Fsub%2Flong"),
            &json!({"s": noise(40_000, 3).iter().map(|b| format!("{b:x}")).collect::<String>()}),
        );
        s.ok("PUT", &format!("/{db}/_local/mark"), &json!({"seq": 7}));
        s.ok("PUT", &format!("/{db}/_design/app"), &json!({
            "views": {"kinds": {"map": DDOC, "reduce": "_stats"}},
            "indexes": {"text": {"index": "function(doc) { if (doc.title) index('title', doc.title, {store: true}); }"}},
            "nouveau": {"words": {"index": "function(doc) { if (doc.title) index('text', 'title', doc.title); }"}},
            "validate_doc_update": "function(n, o) { if (n.bad) throw({forbidden: 'bad'}); }"}));
        s.ok(
            "POST",
            &format!("/{db}/_index"),
            &json!({"index": {"fields": ["kind", "n"]}, "ddoc": "m", "name": "kn"}),
        );
        s.ok("PUT", &format!("/{db}/_revs_limit"), &json!(50));
        s.ok(
            "PUT",
            &format!("/{db}/_access"),
            &json!({"level": "readers", "read": {"names": ["ann"], "roles": ["lab"]}}),
        );
        let v = s.ok("PUT", &format!("/{db}/gone"), &json!({"x": 1}));
        s.ok("POST", &format!("/{db}/_purge"), &json!({"gone": [v["rev"]]}));
    }
    s.ok("PUT", "/parts?partitioned=true&q=2", &Value::Null);
    let docs: Vec<Value> = (0..20)
        .map(|i| json!({"_id": format!("p{}:d{i:02}", i % 4), "n": i}))
        .collect();
    s.ok("POST", "/parts/_bulk_docs", &json!({"docs": docs}));
    s.ok(
        "PUT",
        "/_users/org.couchdb.user:ann",
        &json!({"name": "ann", "password": "apple", "roles": [], "type": "user"}),
    );
    // a server admin and a setting, kept in local.ini
    s.ok("PUT", "/_node/_local/_config/admins/adm", &json!("pw"));
    s.ok(
        "PUT",
        "/_node/_local/_config/couchdb/max_document_size",
        &json!("7000000"),
    );
}

/// Requests whose answers must stay as they were. `before_compaction`: only until then.
fn questions(s: &Server) -> Vec<Value> {
    let mut q = Vec::new();
    let mut get = |path: String| q.push(json!({"method": "GET", "path": path}));
    for db in ["one", "four"] {
        for p in [
            "",
            "/_all_docs?include_docs=true&conflicts=true",
            "/_all_docs?descending=true&limit=5&startkey=\"doc-040\"",
            "/_changes?style=all_docs&include_docs=true",
            "/_local/mark",
            "/_security",
            "/_access",
            "/_revs_limit",
            "/doc-001?revs_info=false&revs=true",
            "/fork?open_revs=all&revs=true",
            "/atts/a.bin",
            "/atts/t.txt",
            "/atts/large.bin",
            "/atts?attachments=true",
            "/volume",
            "/volume/_region/$.vol?r=2:9,3,1:12",
            "/volume/_jpath/$.vol._ArraySize_[2]",
            "/folder%2Fsub%2Flong",
            "/_tree/folder/",
            "/_design/app/_view/kinds?reduce=false&include_docs=true",
            "/_design/app/_view/kinds?group_level=1",
            "/_design/app/_search/text?q=title:atlas&limit=100",
            "/_design/app/_nouveau/words?q=title:scan&limit=100",
            "/_index",
            "/_design/app",
        ] {
            get(format!("/{db}{p}"));
        }
        // a sequence a client has kept
        let all = s.ok("GET", &format!("/{db}/_changes?limit=30"), &Value::Null);
        get(format!("/{db}/_changes?since={}", all["last_seq"].as_str().unwrap()));
    }
    for p in [
        "/_all_dbs",
        "/parts",
        "/parts/_partition/p1",
        "/parts/_partition/p2/_all_docs",
        "/parts/_all_docs?include_docs=true",
        "/_users/org.couchdb.user:ann",
        "/_node/_local/_config/couchdb/max_document_size",
    ] {
        get(p.to_string());
    }
    for db in ["one", "four"] {
        q.push(json!({"method": "POST", "path": format!("/{db}/_find"),
            "body": {"selector": {"kind": "b", "n": {"$gt": 9}}, "sort": [{"kind": "asc"}, {"n": "asc"}], "limit": 40}}));
        let d = s.ok("GET", &format!("/{db}/doc-001?revs=true"), &Value::Null);
        let old = format!("2-{}", d["_revisions"]["ids"][2].as_str().unwrap());
        q.push(json!({"method": "GET", "path": format!("/{db}/doc-001?rev={old}"), "before_compaction": true}));
    }
    q
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/upgrade")
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fairdb-upgrade-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn check(s: &Server, asked: &[Value], compacted: bool, when: &str) {
    for q in asked {
        if compacted && q["before_compaction"] == true {
            continue;
        }
        let got = s.answer(q);
        assert!(
            got == q["answer"],
            "{when}: {} {}\n was: {:.1500}\n is:  {:.1500}",
            q["method"],
            q["path"],
            q["answer"].to_string(),
            got.to_string()
        );
    }
}

#[test]
fn data_of_earlier_releases_opens() {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(fixtures())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "gz"))
        .collect();
    versions.sort();
    assert!(!versions.is_empty());
    for file in versions {
        let version = file.file_name().unwrap().to_str().unwrap().trim_end_matches(".tar.gz");
        let dir = scratch(version);
        tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(&file).unwrap()))
            .unpack(&dir)
            .unwrap();
        let data = dir.join("data");
        let asked: Vec<Value> = serde_json::from_slice(&std::fs::read(dir.join("answers.json")).unwrap()).unwrap();

        let s = Server::start(&data, None);
        check(&s, &asked, false, &format!("{version}, opened"));
        // passwords still count
        let login = |pw: &str| {
            let r = s
                .http
                .get(format!("{}/one/doc-000", s.url))
                .basic_auth("ann", Some(pw))
                .send();
            r.unwrap().status().as_u16()
        };
        assert_eq!((login("apple"), login("pear")), (200, 401), "{version}");
        for db in ["one", "four", "parts"] {
            s.ok("POST", &format!("/{db}/_compact"), &json!({}));
        }
        let t = Instant::now();
        for db in ["one", "four", "parts"] {
            while s.ok("GET", &format!("/{db}"), &Value::Null)["compact_running"] == true {
                assert!(t.elapsed() < Duration::from_secs(60), "{version}: {db} still compacts");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        check(&s, &asked, true, &format!("{version}, compacted"));
        drop(s);

        // written to by this one, and opened again
        let s = Server::start(&data, None);
        check(&s, &asked, true, &format!("{version}, opened again"));
        for db in ["one", "four"] {
            let mut d = s.ok("GET", &format!("/{db}/doc-007"), &Value::Null);
            d["n"] = json!(1007);
            s.ok("PUT", &format!("/{db}/doc-007"), &d);
            s.ok(
                "PUT",
                &format!("/{db}/new"),
                &json!({"kind": "b", "n": 1008, "title": "a new atlas"}),
            );
            let (st, _) = s.send(
                "PUT",
                &format!("/{db}/refused"),
                "application/json",
                b"{\"bad\": 1}".to_vec(),
            );
            assert_eq!(st, 403, "{version}: the validation function");
        }
        drop(s);
        let s = Server::start(&data, None);
        for db in ["one", "four"] {
            let v = s.ok(
                "GET",
                &format!("/{db}/_design/app/_view/kinds?reduce=false&startkey=[\"b\",1000]&endkey=[\"b\",2000]"),
                &Value::Null,
            );
            let ids: Vec<&str> = v["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, ["doc-007", "new"], "{version} {db}");
            let v = s.ok(
                "GET",
                &format!("/{db}/_design/app/_search/text?q=title:new"),
                &Value::Null,
            );
            assert_eq!(v["total_rows"], 1, "{version} {db}");
        }
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Writes this version's file in `fixtures/upgrade` (over the one there: only for a
/// version that is not released yet).
#[test]
#[ignore = "run by hand, before a release"]
fn make_the_fixture() {
    let dir = scratch("made");
    let data = dir.join("data");
    let s = Server::start(&data, Some("adm:pw"));
    fill(&s);
    let mut asked = questions(&s);
    for q in &mut asked {
        q["answer"] = s.answer(q);
    }
    // the indexes are on the disk, and the usage counts (written every 5 seconds)
    std::thread::sleep(Duration::from_secs(6));
    drop(s);
    std::fs::write(dir.join("answers.json"), serde_json::to_vec(&asked).unwrap()).unwrap();
    std::fs::create_dir_all(fixtures()).unwrap();
    let to = fixtures().join(concat!(env!("CARGO_PKG_VERSION"), ".tar.gz"));
    let z = flate2::write::GzEncoder::new(std::fs::File::create(to).unwrap(), flate2::Compression::best());
    let mut t = tar::Builder::new(z);
    // no names or times of the machine it is made on
    t.mode(tar::HeaderMode::Deterministic);
    t.append_dir_all(".", &dir).unwrap();
    t.into_inner().unwrap().finish().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
