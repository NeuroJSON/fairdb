//! Backups of a running server (`/_backup`), a database restored from one (`/_restore`), and
//! a whole data directory (`restore_dir`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use fairdb_http::backup::restore_dir;
use fairdb_http::{router, Config, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = Dir(std::env::temp_dir().join(format!("fairdb-backup-{}-{name}", std::process::id())));
    let _ = std::fs::remove_dir_all(&d.0);
    std::fs::create_dir_all(&d.0).unwrap();
    d
}

fn server_named(data: &Path, backups: &Path, node: &str) -> axum::Router {
    let couch = Couch::new(Config {
        data_dir: Some(data.into()),
        admins: vec![("adm".into(), "pass".into())],
        node_name: node.into(),
        config_file: Some(data.join("local.ini")),
        ini: vec![("backup".into(), "dir".into(), backups.display().to_string())],
        ..Default::default()
    });
    router(couch.unwrap())
}

fn server(data: &Path, backups: &Path) -> axum::Router {
    server_named(data, backups, "fairdb@localhost")
}

async fn send(app: &axum::Router, auth: &str, method: &str, path: &str, body: Body) -> (u16, Vec<u8>) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if !auth.is_empty() {
        b = b.header("authorization", auth);
    }
    let r = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let s = r.status().as_u16();
    (s, r.into_body().collect().await.unwrap().to_bytes().to_vec())
}

const ADM: &str = "Basic YWRtOnBhc3M=";

async fn req(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let b = body.map_or(Body::empty(), |v| Body::from(v.to_string()));
    let (s, b) = send(app, ADM, method, path, b).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn ok(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let (s, v) = req(app, method, path, body).await;
    assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
    v
}

fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Documents with conflicts, deletions, attachments, `_local` ones and a view.
async fn fill(app: &axum::Router, db: &str, params: &str) {
    ok(app, "PUT", &format!("/{db}{params}"), None).await;
    let id = |i: usize| {
        if params.contains("partitioned") {
            format!("p{}:x{i}", i % 5)
        } else {
            format!("x{i}")
        }
    };
    let docs: Vec<Value> = (0..200)
        .map(|i| json!({"_id": id(i), "n": i, "pad": "z".repeat(i * 40)}))
        .collect();
    ok(app, "POST", &format!("/{db}/_bulk_docs"), Some(json!({"docs": docs}))).await;
    for i in 0..4 {
        let rev = ok(app, "GET", &format!("/{db}/{}", id(i)), None).await["_rev"]
            .as_str()
            .unwrap()
            .to_string();
        let path = format!("/{db}/{}/data.bin?rev={rev}", id(i));
        let (s, b) = send(app, ADM, "PUT", &path, Body::from(noise(1_500_000 * i + 10, i as u64))).await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    }
    let rev = ok(app, "GET", &format!("/{db}/{}", id(9)), None).await["_rev"]
        .as_str()
        .unwrap()
        .to_string();
    ok(app, "DELETE", &format!("/{db}/{}?rev={rev}", id(9)), None).await;
    let conflict = json!({"docs": [{"_id": id(10), "_rev": "1-ffffffffffffffffffffffffffffffff", "other": true}], "new_edits": false});
    ok(app, "POST", &format!("/{db}/_bulk_docs"), Some(conflict)).await;
    ok(app, "PUT", &format!("/{db}/_local/mark"), Some(json!({"at": 7}))).await;
    let ddoc = json!({"views": {"v": {"map": "function(d) { emit(d.n, 1); }", "reduce": "_sum"}}, "options": {"partitioned": false}});
    ok(app, "PUT", &format!("/{db}/_design/d"), Some(ddoc)).await;
    ok(
        app,
        "PUT",
        &format!("/{db}/_security"),
        Some(json!({"members": {"names": ["bob"], "roles": []}, "admins": {"names": [], "roles": []}})),
    )
    .await;
    // (built: indexes are not in a backup)
    ok(app, "GET", &format!("/{db}/_design/d/_view/v"), None).await;
}

/// Everything a client can read of a database.
async fn all_of(app: &axum::Router, db: &str) -> Value {
    let mut docs = ok(
        app,
        "GET",
        &format!("/{db}/_all_docs?include_docs=true&attachments=true&conflicts=true"),
        None,
    )
    .await;
    let info = ok(app, "GET", &format!("/{db}"), None).await;
    let mut changes = ok(app, "GET", &format!("/{db}/_changes?style=all_docs"), None).await["results"].clone();
    // (sequences are told apart by more than their number; shards answer in no order)
    let list = changes.as_array_mut().unwrap();
    for c in list.iter_mut() {
        c.as_object_mut().unwrap().remove("seq");
    }
    list.sort_by_key(|c| c["id"].to_string());
    json!({
        "docs": docs["rows"].take(),
        "changes": changes,
        "count": [info["doc_count"], info["doc_del_count"], info["props"]],
        "local": ok(app, "GET", &format!("/{db}/_local/mark"), None).await,
        "security": ok(app, "GET", &format!("/{db}/_security"), None).await,
        "view": ok(app, "GET", &format!("/{db}/_design/d/_view/v"), None).await,
    })
}

const DBS: [(&str, &str); 4] = [
    ("one", "?q=1"),
    ("a/b", "?q=1"),
    ("four", "?q=4"),
    ("parts", "?q=4&partitioned=true"),
];

fn esc(db: &str) -> String {
    db.replace('/', "%2F")
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_comes_back() {
    let d = dir("whole");
    let (data, backups) = (d.0.join("data"), d.0.join("backups"));
    let app = server(&data, &backups);
    let mut want = Vec::new();
    for (db, q) in DBS {
        fill(&app, &esc(db), q).await;
        want.push(all_of(&app, &esc(db)).await);
    }
    ok(&app, "PUT", "/_node/_local/_config/x/kept", Some(json!("yes"))).await;
    let made = ok(&app, "POST", "/_backup", Some(json!({"wait": true}))).await;
    assert_eq!(made["state"], "completed");
    let name = made["backup"].as_str().unwrap().to_string();
    // written after it: not in it
    ok(&app, "PUT", "/one/later", Some(json!({}))).await;
    ok(&app, "DELETE", "/four", None).await;

    let list = ok(&app, "GET", "/_backup", None).await;
    assert_eq!(list["backups"][0]["name"], json!(name));
    assert_eq!(list["backups"][0]["full"], json!(true));
    let names = list["backups"][0]["databases"].as_array().unwrap();
    assert!(DBS.iter().all(|(db, _)| names.contains(&json!(db))), "{names:?}");
    assert_eq!(list["jobs"][0]["state"], "completed");
    let m = ok(&app, "GET", &format!("/_backup/{name}"), None).await;
    assert!(m["files"].as_array().unwrap().len() >= DBS.len());
    let at = backups.join(&name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            (mode(&at), mode(&at.join(".secret")), mode(&at.join("one.redb"))),
            (0o700, 0o600, 0o600)
        );
    }

    // a database of it, beside the ones there are
    for ((db, _), want) in DBS.iter().zip(&want) {
        let to = format!("back/{}", db.replace('/', "-"));
        let r = json!({"backup": name, "database": db, "as": to, "wait": true});
        ok(&app, "POST", "/_restore", Some(r.clone())).await;
        assert_eq!(&all_of(&app, &esc(&to)).await, want, "{db}");
        // never over one
        assert_eq!(req(&app, "POST", "/_restore", Some(r)).await.0, 412);
        // it is a database like any other
        ok(&app, "PUT", &format!("/{}/p1:new", esc(&to)), Some(json!({"n": 1}))).await;
        ok(&app, "DELETE", &format!("/{}", esc(&to)), None).await;
    }
    // under its own name, once that is free
    ok(
        &app,
        "POST",
        "/_restore",
        Some(json!({"backup": name, "database": "four", "wait": true})),
    )
    .await;
    assert_eq!(all_of(&app, "four").await, want[2]);

    // the whole directory, for a server of another name
    let new = d.0.join("new");
    assert!(restore_dir(&at, None).unwrap().contains("whole"));
    restore_dir(&at, Some(&new)).unwrap();
    assert!(restore_dir(&at, Some(&new)).unwrap_err().contains("not empty"));
    let app = server_named(&new, &backups, "other@host");
    for ((db, _), want) in DBS.iter().zip(&want) {
        assert_eq!(&all_of(&app, &esc(db)).await, want, "{db}");
    }
    assert_eq!(req(&app, "GET", "/one/later", None).await.0, 404);
    assert!(std::fs::read_to_string(new.join("local.ini"))
        .unwrap()
        .contains("kept = yes"));
    // a backup is a data directory itself (a copy of one: a server changes it)
    let app = server(&at, &backups);
    assert_eq!(all_of(&app, "one").await, want[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_under_writes_is_of_one_instant() {
    let d = dir("writes");
    let app = server(&d.0.join("data"), &d.0.join("backups"));
    for db in ["w1", "w4"] {
        ok(&app, "PUT", &format!("/{db}?q={}", &db[1..]), None).await;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut writers = Vec::new();
    for w in 0..4 {
        let (app, stop) = (app.clone(), stop.clone());
        writers.push(tokio::spawn(async move {
            // each writes its documents in order: a snapshot has the first so many of them
            let db = if w % 2 == 0 { "w1" } else { "w4" };
            let mut k = 0;
            while !stop.load(Ordering::Relaxed) {
                let path = format!("/{db}/w{w}-{k:06}");
                ok(
                    &app,
                    "PUT",
                    &path,
                    Some(json!({"k": k, "pad": "y".repeat(k * 37 % 9000)})),
                )
                .await;
                if k % 10 == 9 {
                    ok(&app, "POST", &format!("/{db}/_compact"), Some(json!({}))).await;
                }
                k += 1;
            }
            k
        }));
    }
    let mut made = Vec::new();
    for _ in 0..3 {
        let b = ok(&app, "POST", "/_backup", Some(json!({"wait": true}))).await;
        made.push(b["backup"].as_str().unwrap().to_string());
    }
    stop.store(true, Ordering::Relaxed);
    for w in writers {
        assert!(w.await.unwrap() > 0);
    }
    made.sort();
    made.dedup();
    assert_eq!(made.len(), 3);
    for (n, b) in made.iter().enumerate() {
        let m = ok(&app, "GET", &format!("/_backup/{b}"), None).await;
        let to = format!("r{n}");
        ok(
            &app,
            "POST",
            "/_restore",
            Some(json!({"backup": b, "database": "w1", "as": to, "wait": true})),
        )
        .await;
        let rows = ok(&app, "GET", &format!("/{to}/_all_docs?include_docs=true"), None).await;
        let rows = rows["rows"].as_array().unwrap();
        for w in [0, 2] {
            let mine: Vec<_> = rows
                .iter()
                .filter(|r| r["id"].as_str().unwrap().starts_with(&format!("w{w}-")))
                .collect();
            for (k, r) in mine.iter().enumerate() {
                assert_eq!(r["doc"]["k"], json!(k), "a gap in {b}");
                assert_eq!(r["doc"]["pad"].as_str().unwrap().len(), k * 37 % 9000);
            }
        }
        let entry = m["databases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == "w1")
            .unwrap();
        assert_eq!(entry["shards"][0]["doc_count"], json!(rows.len()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn damaged_and_unfinished_backups_are_refused() {
    let d = dir("bad");
    let (data, backups) = (d.0.join("data"), d.0.join("backups"));
    let app = server(&data, &backups);
    fill(&app, "one", "?q=1").await;
    fill(&app, "two", "?q=2").await;
    let b = ok(
        &app,
        "POST",
        "/_backup",
        Some(json!({"databases": ["one", "two"], "wait": true})),
    )
    .await;
    let at = backups.join(b["backup"].as_str().unwrap());
    assert!(
        !at.join(".secret").exists(),
        "a backup of some databases has no secrets"
    );
    let restore = |db: &str| json!({"backup": b["backup"], "database": db, "as": "x", "wait": true});
    // one byte of the value log
    let log = at.join("one.redb.log.0");
    let log = if log.exists() { log } else { at.join("one.redb.log.1") };
    let mut bytes = std::fs::read(&log).unwrap();
    let i = bytes.len() / 2;
    bytes[i] ^= 1;
    std::fs::write(&log, bytes).unwrap();
    let (s, e) = req(&app, "POST", "/_restore", Some(restore("one"))).await;
    assert_eq!(s, 500);
    assert!(e["reason"].as_str().unwrap().contains("damaged"), "{e}");
    assert_eq!(req(&app, "GET", "/x", None).await.0, 404);
    assert!(!data.join(".restore").exists());
    assert!(restore_dir(&at, None).unwrap_err().contains("damaged"));
    // a directory whose restore failed is no server's
    let new = d.0.join("new");
    assert!(restore_dir(&at, Some(&new)).is_err());
    let e = Couch::new(Config {
        data_dir: Some(new),
        ..Default::default()
    })
    .err()
    .unwrap();
    assert!(e.to_string().contains("not finished"), "{e}");
    // the other database is whole
    ok(&app, "POST", "/_restore", Some(restore("two"))).await;
    assert_eq!(all_of(&app, "x").await, all_of(&app, "two").await);
    // without its list it is no backup; nor is a path outside of it a file
    let m: Value = serde_json::from_slice(&std::fs::read(at.join("BACKUP.json")).unwrap()).unwrap();
    let mut evil = m.clone();
    evil["files"][0]["path"] = json!("../../data/.secret");
    std::fs::write(at.join("BACKUP.json"), evil.to_string()).unwrap();
    assert!(restore_dir(&at, None).unwrap_err().contains("bad path"));
    evil["fairdb_backup"] = json!(99);
    std::fs::write(at.join("BACKUP.json"), evil.to_string()).unwrap();
    assert!(restore_dir(&at, None).unwrap_err().contains("newer"));
    std::fs::remove_file(at.join("BACKUP.json")).unwrap();
    assert!(restore_dir(&at, None).unwrap_err().contains("not a complete backup"));
    assert_eq!(req(&app, "POST", "/_restore", Some(restore("two"))).await.0, 404);
    assert_eq!(ok(&app, "GET", "/_backup", None).await["backups"], json!([]));
}

/// A disk that fills: the backup fails, says so, and leaves nothing; the server goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_backup_leaves_nothing() {
    let d = dir("full");
    let backups = d.0.join("backups");
    let app = server(&d.0.join("data"), &backups);
    fill(&app, "one", "?q=1").await;
    fairdb_storage::faults::fail(
        backups.to_str().unwrap(),
        &[fairdb_storage::faults::Op::Write],
        20,
        u64::MAX,
    );
    let (s, e) = req(&app, "POST", "/_backup", Some(json!({"wait": true}))).await;
    assert_eq!(s, 500, "{e}");
    fairdb_storage::faults::clear();
    assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 0);
    let list = ok(&app, "GET", "/_backup", None).await;
    assert_eq!(
        (&list["jobs"][0]["state"], &list["backups"]),
        (&json!("failed"), &json!([]))
    );
    ok(&app, "PUT", "/one/after", Some(json!({}))).await;
    // what a killed server left goes with its next backup; another server's stays
    let uuid = ok(&app, "GET", "/", None).await["uuid"].as_str().unwrap().to_string();
    let (mine, other) = (format!("x.{}.partial", &uuid[..12]), "x.0123456789ab.partial");
    std::fs::create_dir_all(backups.join(&mine)).unwrap();
    std::fs::create_dir_all(backups.join(other)).unwrap();
    ok(&app, "POST", "/_backup", Some(json!({"wait": true}))).await;
    assert!(!backups.join(&mine).exists() && backups.join(other).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn who_may_and_what_is_refused() {
    let d = dir("may");
    let data = d.0.join("data");
    let app = server(&data, &d.0.join("backups"));
    ok(&app, "PUT", "/one", None).await;
    for (m, p) in [
        ("GET", "/_backup"),
        ("POST", "/_backup"),
        ("GET", "/_backup/x"),
        ("POST", "/_restore"),
    ] {
        assert_eq!(send(&app, "", m, p, Body::from("{}")).await.0, 401, "{m} {p}");
    }
    for (m, p, b, want) in [
        ("POST", "/_backup", json!({"databases": ["none"]}), 404),
        ("POST", "/_backup", json!({"databases": []}), 400),
        ("POST", "/_backup", json!({"database": "one"}), 400),
        ("POST", "/_backup", json!({"wait": 1}), 400),
        ("PUT", "/_backup", json!({}), 405),
        ("GET", "/_restore", json!({}), 405),
        ("GET", "/_backup/..", json!({}), 404),
        ("GET", "/_backup/..%2Fdata", json!({}), 404),
        ("POST", "/_restore", json!({}), 400),
        (
            "POST",
            "/_restore",
            json!({"backup": "../data", "database": "one"}),
            404,
        ),
        (
            "POST",
            "/_restore",
            json!({"backup": "x", "database": "one", "as": "Bad Name"}),
            400,
        ),
        // where files are written is not said over HTTP, nor through another setting
        ("PUT", "/_node/_local/_config/backup/dir", json!("/tmp"), 403),
        ("DELETE", "/_node/_local/_config/backup/dir", json!({}), 403),
        (
            "PUT",
            "/_node/_local/_config/x/y",
            json!("a\n[backup]\ndir = /tmp"),
            400,
        ),
        ("PUT", "/_node/_local/_config/x/y%0A[backup]%0Adir", json!("/tmp"), 400),
    ] {
        let (s, v) = req(&app, m, p, Some(b.clone())).await;
        assert_eq!(s, want, "{m} {p} {b}: {v}");
    }
    let saved = std::fs::read_to_string(data.join("local.ini")).unwrap_or_default();
    assert!(!saved.contains("backup"), "{saved}");
    // none of these left a job that never ends
    ok(&app, "POST", "/_backup", Some(json!({"wait": true}))).await;
    // nowhere to put them
    let couch = Couch::new(Config {
        data_dir: Some(d.0.join("data2")),
        admins: vec![("adm".into(), "pass".into())],
        ..Default::default()
    });
    let app = router(couch.unwrap());
    let (s, e) = req(&app, "POST", "/_backup", Some(json!({}))).await;
    assert!(
        s == 400 && e["reason"].as_str().unwrap().contains("[backup] dir"),
        "{e}"
    );
}
