//! Deleted documents purged by themselves (`_auto_purge`, `[couch_auto_purge_plugin]`).

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Config, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn set(app: &axum::Router, section: &str, key: &str, v: &str) {
    let path = format!("/_node/_local/_config/{section}/{key}");
    assert_eq!(call(app, "PUT", &path, Some(json!(v))).await.0, 200);
}

/// `n` documents, all but one of them deleted, one of those with two deleted branches.
async fn fill(app: &axum::Router, db: &str, q: usize, n: usize) {
    assert_eq!(call(app, "PUT", &format!("/{db}?q={q}"), None).await.0, 201);
    let docs: Vec<Value> = (0..n).map(|i| json!({"_id": format!("d{i:03}"), "n": i})).collect();
    let bulk = format!("/{db}/_bulk_docs");
    let made = call(app, "POST", &bulk, Some(json!({"docs": docs}))).await.1;
    let mut gone: Vec<Value> = made.as_array().unwrap()[1..]
        .iter()
        .map(|r| json!({"_id": r["id"], "_rev": r["rev"], "_deleted": true}))
        .collect();
    call(app, "POST", &bulk, Some(json!({"docs": gone.split_off(0)}))).await;
    let other = json!({"_id": "d001", "_rev": "1-abc", "_deleted": true});
    call(app, "POST", &bulk, Some(json!({"docs": [other], "new_edits": false}))).await;
}

async fn deleted(app: &axum::Router, db: &str) -> u64 {
    let info = call(app, "GET", &format!("/{db}"), None).await.1;
    assert_eq!(info["doc_count"], 1);
    info["doc_del_count"].as_u64().unwrap()
}

/// Waits until each database has this many deleted documents.
async fn until(app: &axum::Router, want: &[(&str, u64)]) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let mut have = Vec::new();
        for (db, _) in want {
            have.push((*db, deleted(app, db).await));
        }
        if have == want {
            return;
        }
        assert!(Instant::now() < end, "{have:?}, not {want:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deleted_documents_are_purged() {
    let dir = std::env::temp_dir().join(format!("fairdb-autopurge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let couch = Couch::new(Config {
        data_dir: Some(dir.clone()),
        ..Default::default()
    })
    .unwrap();
    let app = router(couch.clone());
    fairdb_http::start_auto_purge(&couch);
    // by the server's setting; by none; not yet; in shards, in small batches
    fill(&app, "a", 1, 40).await;
    fill(&app, "never", 1, 5).await;
    fill(&app, "later", 1, 5).await;
    fill(&app, "shards", 4, 60).await;

    assert_eq!(call(&app, "GET", "/never/_auto_purge", None).await, (200, json!({})));
    let ttl = |t: &str| Some(json!({"deleted_document_ttl": t}));
    for (db, t) in [("never", "infinity"), ("later", "2_days")] {
        let path = format!("/{db}/_auto_purge");
        assert_eq!(call(&app, "PUT", &path, ttl(t)).await, (201, json!({"ok": true})));
        assert_eq!(call(&app, "GET", &path, None).await.1["deleted_document_ttl"], t);
    }
    for bad in [
        json!({"deleted_document_ttl": "soon"}),
        json!({"deleted_document_ttl": "-1_day"}),
        json!({"deleted_document_ttl": 3}),
        json!({"ttl": "3_days"}),
        json!([]),
    ] {
        let r = call(&app, "PUT", "/a/_auto_purge", Some(bad.clone())).await;
        assert_eq!(r.0, 400, "{bad} {}", r.1);
    }
    assert_eq!(call(&app, "DELETE", "/a/_auto_purge", None).await.0, 405);

    let plugin = "couch_auto_purge_plugin";
    set(&app, plugin, "repeat", "1_sec").await;
    set(&app, plugin, "min_batch_size", "7").await;
    set(&app, plugin, "max_batch_size", "9").await;
    set(&app, plugin, "deleted_document_ttl", "-1_hour").await;
    // off, then only counting: nothing goes
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(deleted(&app, "a").await, 39);
    set(&app, plugin, "dry_run", "true").await;
    set(&app, "couch_scanner_plugins", plugin, "true").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(deleted(&app, "a").await, 39);

    set(&app, plugin, "dry_run", "false").await;
    until(&app, &[("a", 0), ("shards", 0), ("never", 4), ("later", 4)]).await;
    // nothing is left of them, and the live one is as it was
    let revs = call(&app, "GET", "/a/d001?open_revs=all", None).await;
    assert_eq!(revs, call(&app, "GET", "/a/unknown?open_revs=all", None).await);
    assert_eq!(call(&app, "GET", "/a/d000", None).await.1["n"], 0);
    let ch = call(&app, "GET", "/shards/_changes", None).await.1;
    assert_eq!(ch["results"].as_array().unwrap().len(), 1);
    drop(app);
    drop(couch);
    let _ = std::fs::remove_dir_all(&dir);
}
