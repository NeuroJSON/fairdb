//! _changes feeds and the replication endpoints (after CouchDB's changes_test.exs and the
//! replicator's calls in couch_replicator_api_wrap).

use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use lounge_http::{router, Couch};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn raw(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, String) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn call(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (s, t) = raw(app, method, path, body).await;
    (s, serde_json::from_str(&t).unwrap_or(Value::Null))
}

/// One shard: these tests read the feed's order and pass integer sequences (a database of
/// several shards has its own tests).
async fn setup() -> axum::Router {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db?q=1", None).await;
    let docs: Vec<Value> = (0..3).map(|i| json!({"_id": format!("d{i}"), "n": i})).collect();
    call(&app, "POST", "/db/_bulk_docs", Some(json!({ "docs": docs }))).await;
    app
}

fn ids(v: &Value) -> Vec<String> {
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn normal_feed() {
    let app = setup().await;
    let (s, v) = call(&app, "GET", "/db/_changes", None).await;
    assert_eq!(s, 200);
    assert_eq!(ids(&v), ["d0", "d1", "d2"]);
    assert!(v["results"][0]["seq"].as_str().unwrap().starts_with("1-"));
    assert!(v["results"][0]["changes"][0]["rev"].as_str().unwrap().starts_with("1-"));
    assert!(v["last_seq"].as_str().unwrap().starts_with("3-"));
    assert_eq!(v["pending"], 0);
    // since the last_seq: nothing
    let last = v["last_seq"].as_str().unwrap().to_string();
    let (_, v) = call(&app, "GET", &format!("/db/_changes?since={last}"), None).await;
    assert!(ids(&v).is_empty());
    assert_eq!(v["last_seq"], last);
    // limit and pending
    let (_, v) = call(&app, "GET", "/db/_changes?limit=1", None).await;
    assert_eq!((ids(&v), v["pending"].clone()), (vec!["d0".to_string()], json!(2)));
    assert!(v["last_seq"].as_str().unwrap().starts_with("1-"));
    // since as a plain number, descending, since=now
    let (_, v) = call(&app, "GET", "/db/_changes?since=2", None).await;
    assert_eq!(ids(&v), ["d2"]);
    let (_, v) = call(&app, "GET", "/db/_changes?descending=true&limit=2", None).await;
    assert_eq!(ids(&v), ["d2", "d1"]);
    let (_, v) = call(&app, "GET", "/db/_changes?since=now", None).await;
    assert!(ids(&v).is_empty());
    // a deletion moves the document and marks it
    let (_, d) = call(&app, "GET", "/db/d0", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/d0?rev={}", d["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    let (_, v) = call(&app, "GET", "/db/_changes?include_docs=true", None).await;
    assert_eq!(ids(&v), ["d1", "d2", "d0"]);
    assert_eq!(v["results"][2]["deleted"], true);
    assert_eq!(v["results"][2]["doc"]["_deleted"], true);
    assert_eq!(v["results"][0]["doc"]["n"], 1);
    assert_eq!(call(&app, "GET", "/db/_changes?feed=bogus", None).await.0, 400);
    assert_eq!(
        call(&app, "GET", "/db/_changes?filter=app/f", None).await.0,
        404,
        "no such design document"
    );
}

#[tokio::test]
async fn filters_and_styles() {
    let app = setup().await;
    call(&app, "PUT", "/db/_design/x", Some(json!({}))).await;
    let (_, v) = call(
        &app,
        "GET",
        "/db/_changes?filter=_doc_ids&doc_ids=%5B%22d2%22,%22d0%22%5D",
        None,
    )
    .await;
    assert_eq!(ids(&v), ["d0", "d2"]);
    let (_, v) = call(
        &app,
        "POST",
        "/db/_changes?filter=_doc_ids",
        Some(json!({"doc_ids":["d1"]})),
    )
    .await;
    assert_eq!(ids(&v), ["d1"]);
    let (_, v) = call(&app, "GET", "/db/_changes?filter=_design", None).await;
    assert_eq!(ids(&v), ["_design/x"]);
    // style=all_docs lists every leaf
    call(
        &app,
        "POST",
        "/db/_bulk_docs",
        Some(json!({"new_edits":false,"docs":[
        {"_id":"c","_rev":"1-aaa"}, {"_id":"c","_rev":"1-bbb"}]})),
    )
    .await;
    let (_, v) = call(
        &app,
        "GET",
        "/db/_changes?style=all_docs&filter=_doc_ids&doc_ids=%5B%22c%22%5D",
        None,
    )
    .await;
    assert_eq!(v["results"][0]["changes"], json!([{"rev":"1-bbb"},{"rev":"1-aaa"}]));
    let (_, v) = call(&app, "GET", "/db/_changes?filter=_doc_ids&doc_ids=%5B%22c%22%5D", None).await;
    assert_eq!(v["results"][0]["changes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn longpoll_waits_for_the_next_change() {
    let app = setup().await;
    let app2 = app.clone();
    let poll = tokio::spawn(async move { call(&app2, "GET", "/db/_changes?feed=longpoll&since=now", None).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!poll.is_finished(), "longpoll waits while nothing changes");
    call(&app, "PUT", "/db/new", Some(json!({}))).await;
    let (s, v) = tokio::time::timeout(Duration::from_secs(5), poll)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s, 200);
    assert_eq!(ids(&v), ["new"]);
    assert!(v["last_seq"].as_str().unwrap().starts_with("4-"));
    // with changes pending it answers at once; with none, at the timeout
    let (_, v) = call(&app, "GET", "/db/_changes?feed=longpoll&since=1", None).await;
    assert_eq!(ids(&v), ["d1", "d2", "new"]);
    let t0 = std::time::Instant::now();
    let (_, v) = call(&app, "GET", "/db/_changes?feed=longpoll&since=now&timeout=100", None).await;
    assert!(ids(&v).is_empty());
    assert!(t0.elapsed() >= Duration::from_millis(100));
}

#[tokio::test]
async fn continuous_and_eventsource() {
    let app = setup().await;
    let app2 = app.clone();
    let feed =
        tokio::spawn(async move { raw(&app2, "GET", "/db/_changes?feed=continuous&timeout=500&since=2", None).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    call(&app, "PUT", "/db/late", Some(json!({}))).await;
    let (s, text) = tokio::time::timeout(Duration::from_secs(5), feed)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s, 200);
    let lines: Vec<Value> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert_eq!(lines[0]["id"], "d2");
    assert_eq!(lines[1]["id"], "late");
    assert!(lines[2]["last_seq"].as_str().unwrap().starts_with("4-"));
    // heartbeats keep the feed open; a limit ends it
    let (_, text) = raw(&app, "GET", "/db/_changes?feed=continuous&heartbeat=50&limit=2", None).await;
    assert_eq!(text.lines().filter(|l| !l.is_empty()).count(), 3);
    let (_, text) = raw(&app, "GET", "/db/_changes?feed=eventsource&timeout=100&since=3", None).await;
    assert!(text.starts_with("data: {"), "{text}");
    assert!(text.contains("\nid: \"4-"));
}

#[tokio::test]
async fn replication_endpoints() {
    let app = setup().await;
    let (_, d) = call(&app, "GET", "/db/d1", None).await;
    let rev = d["_rev"].as_str().unwrap().to_string();
    // _revs_diff: missing revisions with their possible ancestors; nothing for known ones
    let (s, v) = call(
        &app,
        "POST",
        "/db/_revs_diff",
        Some(json!({"d1": [rev.clone(), "2-zzz"], "d2": [], "x": ["1-a"]})),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(
        v,
        json!({"d1": {"missing": ["2-zzz"], "possible_ancestors": [rev.clone()]}, "x": {"missing": ["1-a"]}})
    );
    let (_, v) = call(
        &app,
        "POST",
        "/db/_missing_revs",
        Some(json!({"d1": [rev.clone(), "2-zzz"]})),
    )
    .await;
    assert_eq!(v, json!({"missing_revs": {"d1": ["2-zzz"]}}));
    // _bulk_get
    let (s, v) = call(
        &app,
        "POST",
        "/db/_bulk_get?revs=true",
        Some(json!({"docs": [
        {"id": "d1", "rev": rev}, {"id": "d2"}, {"id": "d1", "rev": "9-nope"}, {"id": "gone"}]})),
    )
    .await;
    assert_eq!(s, 200);
    let r = &v["results"];
    assert_eq!(r[0]["docs"][0]["ok"]["n"], 1);
    assert_eq!(r[0]["docs"][0]["ok"]["_revisions"]["start"], 1);
    assert_eq!(r[1]["docs"][0]["ok"]["_id"], "d2");
    assert_eq!(r[2]["docs"][0]["error"]["error"], "not_found");
    assert_eq!(r[2]["docs"][0]["error"]["rev"], "9-nope");
    assert_eq!(r[3]["docs"][0]["error"]["error"], "not_found");
    assert_eq!(r[3]["id"], "gone");
}

/// Reads a streamed answer for `ms` milliseconds, then leaves.
async fn stream_for(app: &axum::Router, path: &str, accept: Option<&str>, ms: u64) -> Vec<u8> {
    use http_body_util::BodyExt as _;
    let mut b = axum::http::Request::builder().method("GET").uri(path);
    if let Some(a) = accept {
        b = b.header("accept", a);
    }
    let resp = tower::ServiceExt::oneshot(app.clone(), b.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let mut body = resp.into_body();
    let mut out = Vec::new();
    let end = tokio::time::Instant::now() + std::time::Duration::from_millis(ms);
    while let Ok(Some(Ok(f))) = tokio::time::timeout_at(end, body.frame()).await {
        if let Ok(d) = f.into_data() {
            out.extend_from_slice(&d);
        }
    }
    out
}

/// Refused parameters, filters that fail, BJData rows with times and deletions, and the
/// heartbeats of each feed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_edges_and_heartbeats() {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", None).await;
    for i in 0..3 {
        call(&app, "PUT", &format!("/db/d{i}"), Some(json!({"n": i}))).await;
    }
    let (_, d2) = call(&app, "GET", "/db/d2", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/d2?rev={}", d2["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    call(
        &app,
        "PUT",
        "/db/_design/f",
        Some(
            json!({"filters": {"boom": "function(doc, req) { if (doc.n == 1) throw 'no'; return true; }",
                                "bad": "function(doc, req) { return doc.nonesuch.x; }"}}),
        ),
    )
    .await;
    // refused
    assert_eq!(call(&app, "GET", "/db/_changes?style=some", None).await.0, 400);
    assert_eq!(
        call(&app, "GET", "/db/_changes?filter=_doc_ids&doc_ids=%22d0%22", None)
            .await
            .0,
        400
    );
    assert_eq!(call(&app, "PUT", "/db/_changes", None).await.0, 405);
    // a filter that throws fails the request, as CouchDB's filter.js (no catch) does
    for f in ["f/boom", "f/bad"] {
        let (s, v) = call(&app, "GET", &format!("/db/_changes?filter={f}"), None).await;
        assert_eq!((s, v["error"].as_str()), (500, Some("os_process_error")), "{f}: {v}");
    }
    // a selector: deleted documents are not matched
    let (_, v) = call(
        &app,
        "POST",
        "/db/_changes?filter=_selector",
        Some(json!({"selector": {"n": {"$gte": 0}}})),
    )
    .await;
    assert_eq!(v["results"].as_array().unwrap().len(), 2, "{v}");
    // BJData rows: times, and a deleted document's doc
    let b = stream_for(
        &app,
        "/db/_changes?times=true&include_docs=true",
        Some("application/bjdata"),
        2000,
    )
    .await;
    let v = serde_json::Value::from(&lounge_bjdata::decode(&b).unwrap());
    let rows = v["results"].as_array().unwrap();
    assert!(rows.iter().all(|r| r["time"].is_string()), "{v}");
    let del = rows.iter().find(|r| r["id"] == "d2").unwrap();
    assert_eq!(del["deleted"], true);
    assert_eq!(del["doc"]["_deleted"], true, "{v}");
    // heartbeats: eventsource with and without sequences; continuous in JSON and BJData
    let t =
        String::from_utf8(stream_for(&app, "/db/_changes?feed=eventsource&since=now&heartbeat=50", None, 300).await)
            .unwrap();
    assert!(t.contains("event: heartbeat\ndata: \n\n"), "{t}");
    let t = String::from_utf8(
        stream_for(
            &app,
            "/db/_changes?feed=eventsource&since=0&limit=1&heartbeat=50&heartbeat_seq=true",
            None,
            300,
        )
        .await,
    )
    .unwrap();
    assert!(t.contains("data: {"), "{t}");
    let t = String::from_utf8(
        stream_for(
            &app,
            "/db/_changes?feed=continuous&since=now&heartbeat=50&heartbeat_seq=true",
            None,
            300,
        )
        .await,
    )
    .unwrap();
    assert!(t.contains("\"id\":null"), "{t}");
    let t = String::from_utf8(stream_for(&app, "/db/_changes?feed=continuous&since=now&heartbeat=50", None, 300).await)
        .unwrap();
    assert!(t.starts_with('\n'), "{t:?}");
    let b = stream_for(
        &app,
        "/db/_changes?feed=continuous&since=now&heartbeat=50&heartbeat_seq=true",
        Some("application/bjdata"),
        300,
    )
    .await;
    let vals = lounge_bjdata::decode_all(&b, &Default::default()).unwrap();
    assert!(
        !vals.is_empty() && vals.iter().all(|v| matches!(v, lounge_jvalue::JValue::Object(_))),
        "{b:?}"
    );
    let b = stream_for(
        &app,
        "/db/_changes?feed=continuous&since=now&heartbeat=50",
        Some("application/bjdata"),
        300,
    )
    .await;
    assert!(!b.is_empty() && b.iter().all(|c| *c == b'N'), "{b:?}");
}
