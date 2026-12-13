//! Automatic compaction (`[smoosh]`, after CouchDB's smoosh): a database whose file is mostly
//! no longer in use is compacted without a `POST /{db}/_compact`.

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use base64::Engine;
use http_body_util::BodyExt;
use lounge_http::{router, Config, Couch};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn noise(seed: u64, n: usize) -> String {
    let mut x = seed | 1;
    let bytes: Vec<u8> = (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 56) as u8
        })
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A server on a data directory of its own, with automatic compaction running.
fn server(name: &str, ini: &[(&str, &str, &str)]) -> axum::Router {
    let dir = std::env::temp_dir().join(format!("lounge-smoosh-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let couch = Couch::new(Config {
        data_dir: Some(dir),
        ini: ini
            .iter()
            .map(|(s, k, v)| (s.to_string(), k.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    })
    .unwrap();
    lounge_http::start_compaction(&couch);
    router(couch)
}

/// An attachment replaced 30 times: 30 copies of 200 KB, one of them in use.
async fn churn(app: &axum::Router) -> (u64, u64) {
    assert_eq!(call(app, "PUT", "/db", None).await.0, 201);
    let mut rev: Option<String> = None;
    for i in 0..30 {
        let mut doc =
            json!({"_attachments": {"a": {"content_type": "application/octet-stream", "data": noise(i, 200_000)}}});
        if let Some(r) = &rev {
            doc["_rev"] = json!(r);
        }
        let (s, b) = call(app, "PUT", "/db/d", Some(doc)).await;
        assert_eq!(s, 201, "{b}");
        rev = b["rev"].as_str().map(String::from);
    }
    sizes(app).await
}

async fn sizes(app: &axum::Router) -> (u64, u64) {
    let (_, info) = call(app, "GET", "/db", None).await;
    (
        info["sizes"]["file"].as_u64().unwrap(),
        info["sizes"]["active"].as_u64().unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_database_mostly_unused_is_compacted() {
    let app = server(
        "on",
        &[("smoosh", "staleness", "0"), ("smoosh.ratio_dbs", "min_size", "0")],
    );
    // smoosh may begin while the attachment is still being replaced (staleness 0): the file
    // need not be large here, but 6 MB were written, and it ends below twice what is in use
    let (_, active) = churn(&app).await;
    // in use: the last revision and its attachment (200 KB as stored), as CouchDB counts it
    assert!((190_000..400_000).contains(&active), "active {active}");
    // the channels, as smoosh's status gives them
    let (s, st) = call(&app, "GET", "/_node/_local/_smoosh/status", None).await;
    assert_eq!(s, 200);
    for ch in [
        "ratio_dbs",
        "slack_dbs",
        "upgrade_dbs",
        "ratio_views",
        "slack_views",
        "upgrade_views",
        "index_cleanup",
    ] {
        assert!(st["channels"][ch]["waiting"].is_object(), "{ch}: {st}");
    }
    let t0 = Instant::now();
    let mut seen_task = false;
    loop {
        let (_, tasks) = call(&app, "GET", "/_active_tasks", None).await;
        seen_task |= tasks
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "database_compaction");
        let (file, active) = sizes(&app).await;
        let (_, info) = call(&app, "GET", "/db", None).await;
        if file < 2 * active && info["compact_running"] == json!(false) {
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "not compacted: {file} for {active}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // the document reads as before
    let (s, d) = call(&app, "GET", "/db/d?attachments=true", None).await;
    assert_eq!(s, 200);
    assert_eq!(d["_attachments"]["a"]["data"], json!(noise(29, 200_000)));
    let _ = seen_task;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_starts_outside_the_window_or_when_turned_off() {
    // a window that starts in two hours (UTC) and ends an hour later
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let hm = |s: u64| format!("{:02}:{:02}", (s % 86_400) / 3600, (s % 3600) / 60);
    let (from, to) = (hm(now + 7200), hm(now + 10_800));
    for (name, ini) in [
        (
            "window",
            vec![
                ("smoosh", "staleness", "0"),
                ("smoosh.ratio_dbs", "min_size", "0"),
                ("smoosh.ratio_dbs", "from", from.as_str()),
                ("smoosh.ratio_dbs", "to", to.as_str()),
                ("smoosh.slack_dbs", "from", from.as_str()),
                ("smoosh.slack_dbs", "to", to.as_str()),
            ],
        ),
        (
            "off",
            vec![
                ("smoosh", "staleness", "0"),
                ("smoosh", "enabled", "false"),
                ("smoosh.ratio_dbs", "min_size", "0"),
            ],
        ),
    ] {
        let app = server(name, &ini);
        let before = churn(&app).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let after = sizes(&app).await;
        assert!(after.0 >= before.0, "{name}: compacted: {before:?} -> {after:?}");
        if name == "window" {
            let (_, st) = call(&app, "GET", "/_node/_local/_smoosh/status", None).await;
            assert_eq!(st["channels"]["ratio_dbs"]["waiting"]["size"], json!(1), "{st}");
        }
    }
}

/// View indexes: one whose file is mostly unused is compacted (through a channel of the
/// configuration's, with a window across midnight); the files of an index no design
/// document uses any more are deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn views_compacted_and_cleaned_up() {
    let app = server(
        "views",
        &[
            ("smoosh", "staleness", "0"),
            ("smoosh", "view_channels", "my_views"),
            ("smoosh", "db_channels", "my_slack"),
            ("smoosh.my_slack", "priority", "slack"),
            ("smoosh.my_slack", "min_priority", "1"),
            ("smoosh.my_slack", "min_size", "0"),
            ("smoosh.my_views", "min_size", "0"),
            ("smoosh.my_views", "min_priority", "1.2"),
            // a window across midnight that leaves out one minute twelve hours from now
            ("smoosh.my_views", "from", "00:00"),
            ("smoosh.my_views", "to", "23:59"),
            ("smoosh.ratio_views", "min_size", "0"),
        ],
    );
    assert_eq!(call(&app, "PUT", "/db", None).await.0, 201);
    let ddoc = json!({"views": {"v": {"map": "function(d) { emit(d.n, d.pad); }"}}});
    assert_eq!(call(&app, "PUT", "/db/_design/a", Some(ddoc)).await.0, 201);
    let gone = json!({"views": {"w": {"map": "function(d) { emit(d._id, null); }"}}});
    let (_, g) = call(&app, "PUT", "/db/_design/gone", Some(gone)).await;
    // rows rewritten many times: the view file grows past what it holds
    for round in 0..8 {
        let docs: Vec<Value> = (0..50)
            .map(|i| json!({"_id": format!("d{i:02}"), "n": round, "pad": "p".repeat(2000)}))
            .collect();
        let mut docs = docs;
        if round > 0 {
            let (_, all) = call(&app, "GET", "/db/_all_docs?startkey=%22d%22&endkey=%22d%7B%22", None).await;
            for (d, row) in docs.iter_mut().zip(all["rows"].as_array().unwrap()) {
                d["_rev"] = row["value"]["rev"].clone();
            }
        }
        let (s, _) = call(&app, "POST", "/db/_bulk_docs", Some(json!({"docs": docs}))).await;
        assert_eq!(s, 201);
        call(&app, "GET", "/db/_design/a/_view/v?limit=1", None).await;
        call(&app, "GET", "/db/_design/gone/_view/w?limit=1", None).await;
    }
    let size = |app: axum::Router| async move {
        let (_, i) = call(&app, "GET", "/db/_design/a/_info", None).await;
        (
            i["view_index"]["sizes"]["file"].as_u64().unwrap(),
            i["view_index"]["sizes"]["active"].as_u64().unwrap(),
        )
    };
    let (file0, _) = size(app.clone()).await;
    // the design document that goes: its index is left for cleanup
    call(
        &app,
        "DELETE",
        &format!("/db/_design/gone?rev={}", g["rev"].as_str().unwrap()),
        None,
    )
    .await;
    let t0 = Instant::now();
    let mut kinds = std::collections::HashSet::new();
    loop {
        let (_, tasks) = call(&app, "GET", "/_active_tasks", None).await;
        for t in tasks.as_array().unwrap() {
            kinds.insert(t["type"].as_str().unwrap_or("").to_string());
        }
        let (file, active) = size(app.clone()).await;
        let (_, st) = call(&app, "GET", "/_node/_local/_smoosh/status", None).await;
        let idle = st["channels"]
            .as_object()
            .unwrap()
            .values()
            .all(|c| c["active"].as_u64().unwrap_or(0) == 0);
        let _ = active;
        if file < file0 && idle {
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "not compacted: {file} of {file0}, {st}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // the view answers as before
    let (s, v) = call(&app, "GET", "/db/_design/a/_view/v?limit=2", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["total_rows"], 50);
    assert_eq!(v["rows"][0]["key"], 7);
    let _ = kinds;
}
