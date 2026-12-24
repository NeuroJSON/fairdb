//! Databases nobody uses are closed, and opened again when asked for: after a while
//! (`[fairdb] close_idle_after`), and to keep to `[couchdb] max_dbs_open`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Config, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const AUTH: &str = "Basic YWRtOnBhc3M=";

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server(name: &str, ini: &[(&str, &str, &str)]) -> (Dir, Arc<Couch>, axum::Router) {
    let dir = Dir(std::env::temp_dir().join(format!("fairdb-idle-{}-{name}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let couch = Couch::new(Config {
        data_dir: Some(dir.0.clone()),
        admins: vec![("adm".into(), "pass".into())],
        ini: ini
            .iter()
            .map(|(s, k, v)| (s.to_string(), k.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    })
    .unwrap();
    let app = router(couch.clone());
    (dir, couch, app)
}

async fn send(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> axum::response::Response {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", AUTH)
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    app.clone().oneshot(req).await.unwrap()
}

async fn ok(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> Value {
    let r = send(app, method, path, body).await;
    let s = r.status().as_u16();
    let b = r.into_body().collect().await.unwrap().to_bytes();
    assert!(
        (200..300).contains(&s),
        "{method} {path}: {s} {}",
        String::from_utf8_lossy(&b)
    );
    serde_json::from_slice(&b).unwrap_or(Value::Null)
}

/// Closes everything that nothing uses (what a finished request had is let go of a moment
/// after its answer).
async fn close_all(couch: &Couch, left: usize) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        couch.close_unused_for(Duration::ZERO);
        if couch.open_count() == left {
            return;
        }
        assert!(Instant::now() < end, "{} open, not {left}", couch.open_count());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn ddoc() -> Value {
    json!({
        "views": {"v": {"map": "function(d) { emit(d.n, 1); }", "reduce": "_sum"}},
        "indexes": {"s": {"index": "function(d) { index('n', d.n, {store: true}); }"}},
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_databases_open_again_as_they_were() {
    let (_dir, couch, app) = server("again", &[]);
    for (db, q) in [("one", 1), ("four", 4)] {
        ok(&app, "PUT", &format!("/{db}?q={q}"), None).await;
        ok(&app, "PUT", &format!("/{db}/_design/d"), Some(ddoc())).await;
        for round in 1..=3u64 {
            ok(&app, "PUT", &format!("/{db}/x{round}"), Some(json!({"n": round}))).await;
            let v = ok(&app, "GET", &format!("/{db}/_design/d/_view/v"), None).await;
            assert_eq!(v["rows"][0]["value"], json!(round));
            let v = ok(
                &app,
                "GET",
                &format!("/{db}/_design/d/_search/s?q=n:%5B0%20TO%209%5D"),
                None,
            )
            .await;
            assert_eq!(v["total_rows"], json!(round));
            let before = ok(&app, "GET", &format!("/{db}"), None).await;
            close_all(&couch, 0).await;
            let after = ok(&app, "GET", &format!("/{db}"), None).await;
            assert_eq!(after["doc_count"], json!(round + 1));
            assert_eq!(after["doc_count"], before["doc_count"]);
            // (the opaque part of a sequence may differ)
            let n = |v: &Value| {
                v["update_seq"]
                    .to_string()
                    .trim_matches('"')
                    .split('-')
                    .next()
                    .unwrap()
                    .to_string()
            };
            assert_eq!(n(&after), n(&before));
            let v = ok(&app, "GET", &format!("/{db}/_design/d/_view/v?reduce=false"), None).await;
            assert_eq!(v["total_rows"], json!(round));
        }
        ok(&app, "GET", &format!("/{db}/_security"), None).await;
    }
    // a database asked for lately stays
    assert_eq!(couch.close_unused_for(Duration::from_secs(60)), 0);
    // one that was closed can be deleted, and made again with nothing left
    close_all(&couch, 0).await;
    ok(&app, "DELETE", "/one", None).await;
    ok(&app, "PUT", "/one", None).await;
    assert_eq!(ok(&app, "GET", "/one", None).await["doc_count"], json!(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feed_keeps_its_database_open() {
    let (_dir, couch, app) = server("feed", &[]);
    ok(&app, "PUT", "/fed", None).await;
    ok(&app, "PUT", "/other", None).await;
    let feed = send(&app, "GET", "/fed/_changes?feed=continuous&heartbeat=1000", None).await;
    let mut body = feed.into_body();
    close_all(&couch, 1).await;
    // it still gets the changes
    ok(&app, "PUT", "/fed/doc", Some(json!({}))).await;
    let mut seen = String::new();
    while !seen.contains("\"doc\"") {
        let f = tokio::time::timeout(Duration::from_secs(10), body.frame()).await;
        seen += &String::from_utf8_lossy(f.unwrap().unwrap().unwrap().data_ref().unwrap());
    }
    drop(body);
    close_all(&couch, 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_open_files_keep_to_the_limit() {
    let (_dir, couch, app) = server("limit", &[("couchdb", "max_dbs_open", "5")]);
    for i in 0..12 {
        ok(&app, "PUT", &format!("/d{i}?q=1"), None).await;
        ok(&app, "PUT", &format!("/d{i}/x"), Some(json!({"n": i}))).await;
        assert!(couch.open_count() <= 6, "{}", couch.open_count());
    }
    for i in 0..12 {
        assert_eq!(ok(&app, "GET", &format!("/d{i}/x"), None).await["n"], json!(i));
        // (one that a request is still letting go of may stay)
        assert!(couch.open_count() <= 6, "{}", couch.open_count());
    }
    // each shard is a file
    ok(&app, "PUT", "/wide?q=4", None).await;
    assert!(couch.open_count() <= 3, "{}", couch.open_count());
    // names that are no database close none
    let open = couch.open_count();
    for i in 0..5 {
        assert_eq!(
            send(&app, "GET", &format!("/none{i}"), None).await.status().as_u16(),
            404
        );
    }
    assert_eq!(couch.open_count(), open);
}

/// Requests on more databases than may be open, while idle ones are closed as fast as can
/// be: every one is answered, and no write is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_under_load_loses_nothing() {
    const DBS: usize = 10;
    const EACH: usize = 40;
    let (_dir, couch, app) = server("load", &[("couchdb", "max_dbs_open", "3")]);
    for i in 0..DBS {
        let q = 1 + i % 2;
        ok(&app, "PUT", &format!("/l{i}?q={q}"), None).await;
        ok(&app, "PUT", &format!("/l{i}/_design/d"), Some(ddoc())).await;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let closer = {
        let (couch, stop) = (couch.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut n = 0;
            while !stop.load(Ordering::Relaxed) {
                n += couch.close_unused_for(Duration::ZERO);
            }
            n
        })
    };
    let mut tasks = Vec::new();
    for w in 0..8 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            for k in 0..EACH {
                let db = (w * 3 + k) % DBS;
                ok(&app, "PUT", &format!("/l{db}/w{w}-{k}"), Some(json!({"n": 1}))).await;
                match k % 4 {
                    0 => drop(ok(&app, "GET", &format!("/l{db}/_design/d/_view/v"), None).await),
                    1 => drop(ok(&app, "GET", &format!("/l{db}/_all_docs?include_docs=true"), None).await),
                    2 => drop(ok(&app, "GET", &format!("/l{db}/_design/d/_search/s?q=n:1"), None).await),
                    _ => drop(ok(&app, "GET", &format!("/l{db}/_changes"), None).await),
                }
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    assert!(closer.join().unwrap() > 0);
    let mut docs = 0;
    for i in 0..DBS {
        let n = ok(&app, "GET", &format!("/l{i}"), None).await["doc_count"]
            .as_u64()
            .unwrap()
            - 1;
        if n > 0 {
            let v = ok(&app, "GET", &format!("/l{i}/_design/d/_view/v"), None).await;
            assert_eq!(v["rows"][0]["value"], json!(n));
        }
        docs += n;
    }
    assert_eq!(docs as usize, 8 * EACH);
}

/// A server killed while it saves a search index leaves files the index's last commit does
/// not name; the update made again after the start gives its files the same names. (Here the
/// index is put back to the commit before, with the later files left in place.)
#[tokio::test(flavor = "multi_thread")]
async fn a_search_update_cut_short_is_made_again() {
    fn metas(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                metas(&e.path(), out);
            } else if e.file_name() == "meta.json" {
                out.push(e.path());
            }
        }
    }
    let (dir, couch, app) = server("cut", &[]);
    ok(&app, "PUT", "/s?q=1", None).await;
    ok(&app, "PUT", "/s/_design/d", Some(ddoc())).await;
    let docs: Vec<Value> = (0..20).map(|i| json!({"_id": format!("x{i}"), "n": 1})).collect();
    ok(&app, "POST", "/s/_bulk_docs", Some(json!({"docs": docs}))).await;
    let count = |n: u64| {
        let app = app.clone();
        async move {
            let v = ok(&app, "GET", &format!("/s/_design/d/_search/s?q=n:{n}"), None).await;
            v["total_rows"].as_u64().unwrap()
        }
    };
    assert_eq!(count(1).await, 20);
    close_all(&couch, 0).await;
    let mut found = Vec::new();
    metas(&dir.0, &mut found);
    assert_eq!(found.len(), 1, "{found:?}");
    let before = std::fs::read(&found[0]).unwrap();
    // an update that deletes from the segment there is
    let rev = ok(&app, "GET", "/s/x3", None).await["_rev"].clone();
    ok(&app, "PUT", "/s/x3", Some(json!({"n": 2, "_rev": rev}))).await;
    assert_eq!((count(1).await, count(2).await), (19, 1));
    close_all(&couch, 0).await;
    let left = std::fs::read_dir(found[0].parent().unwrap()).unwrap().flatten();
    assert!(left
        .into_iter()
        .any(|e| e.path().extension().is_some_and(|x| x == "del")));
    std::fs::write(&found[0], before).unwrap();
    assert_eq!((count(1).await, count(2).await), (19, 1));
}
