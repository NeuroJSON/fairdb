//! Writing part of a document: `PATCH` (JSON Patch, JSON Merge Patch) and `_jpath` writes.

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, method: &str, path: &str, ct: &str, body: Option<Value>) -> (u16, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", ct)
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

async fn call(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    send(app, method, path, "application/json", body).await
}

async fn setup() -> axum::Router {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", None).await;
    let (s, _) = call(
        &app,
        "PUT",
        "/db/ds1",
        Some(json!({
            "meta": {"name": "BART", "subjects": 16},
            "tags": ["mri", "risk"],
            "_attachments": {"README": {"content_type": "text/plain", "data": "aGVsbG8="}}
        })),
    )
    .await;
    assert_eq!(s, 201);
    app
}

#[tokio::test]
async fn json_patch_and_merge_patch() {
    let app = setup().await;
    let (_, d) = call(&app, "GET", "/db/ds1", None).await;
    let rev = d["_rev"].as_str().unwrap().to_string();
    let (s, v) = send(
        &app,
        "PATCH",
        &format!("/db/ds1?rev={rev}"),
        "application/json-patch+json",
        Some(json!([
            {"op": "test", "path": "/meta/subjects", "value": 16},
            {"op": "replace", "path": "/meta/subjects", "value": 17},
            {"op": "add", "path": "/tags/-", "value": "bold"},
            {"op": "incr", "path": "/views", "value": 1}
        ])),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    assert!(v["rev"].as_str().unwrap().starts_with("2-"));
    let (_, d) = call(&app, "GET", "/db/ds1", None).await;
    assert_eq!(d["meta"], json!({"name": "BART", "subjects": 17}));
    assert_eq!(d["tags"], json!(["mri", "risk", "bold"]));
    assert_eq!(d["views"], 1);
    // the attachment stays
    assert_eq!(d["_attachments"]["README"]["length"], 5);
    // the old revision again: a conflict
    let (s, _) = send(
        &app,
        "PATCH",
        &format!("/db/ds1?rev={rev}"),
        "application/json-patch+json",
        Some(json!([{"op": "remove", "path": "/tags"}])),
    )
    .await;
    assert_eq!(s, 409);
    // a failed test changes nothing
    let (s, v) = send(
        &app,
        "PATCH",
        "/db/ds1",
        "application/json-patch+json",
        Some(json!([{"op": "remove", "path": "/tags"}, {"op": "test", "path": "/meta/name", "value": "x"}])),
    )
    .await;
    assert_eq!((s, v["error"].as_str()), (412, Some("test_failed")));
    let (_, d) = call(&app, "GET", "/db/ds1", None).await;
    assert!(d["_rev"].as_str().unwrap().starts_with("2-"));
    // a merge patch, without a revision: applied to the current one
    let (s, _) = send(
        &app,
        "PATCH",
        "/db/ds1",
        "application/merge-patch+json",
        Some(json!({"meta": {"subjects": null, "site": "Stanford"}, "tags": ["a"]})),
    )
    .await;
    assert_eq!(s, 201);
    let (_, d) = call(&app, "GET", "/db/ds1", None).await;
    assert_eq!(d["meta"], json!({"name": "BART", "site": "Stanford"}));
    assert_eq!(d["tags"], json!(["a"]));
    // the document's own members are not patched
    let (s, v) = call(&app, "PATCH", "/db/ds1", Some(json!({"_deleted": true}))).await;
    assert_eq!((s, v["error"].as_str()), (400, Some("doc_validation")));
    let (s, _) = call(&app, "PATCH", "/db/missing", Some(json!({"a": 1}))).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn jpath_writes() {
    let app = setup().await;
    let (s, _) = call(&app, "PUT", "/db/ds1/_jpath/$.meta.subjects", Some(json!(20))).await;
    assert_eq!(s, 201);
    let (s, _) = call(&app, "PUT", "/db/ds1/_jpath/$.tags[1]", Some(json!("gamble"))).await;
    assert_eq!(s, 201);
    let (s, _) = call(&app, "PUT", "/db/ds1/_jpath/$.a.b.c", Some(json!(true))).await;
    assert_eq!(s, 409);
    let (s, _) = call(&app, "PUT", "/db/ds1/_jpath/$.a.b.c?create=true", Some(json!(true))).await;
    assert_eq!(s, 201);
    let (s, _) = call(&app, "DELETE", "/db/ds1/_jpath/$.meta.name", None).await;
    assert_eq!(s, 201);
    let (_, d) = call(&app, "GET", "/db/ds1", None).await;
    assert_eq!(d["meta"], json!({"subjects": 20}));
    assert_eq!(d["tags"], json!(["mri", "gamble"]));
    assert_eq!(d["a"], json!({"b": {"c": true}}));
    let (_, v) = call(&app, "GET", "/db/ds1/_jpath/$.meta.subjects", None).await;
    assert_eq!(v, json!(20));
}

#[tokio::test]
async fn validation_and_races() {
    let app = setup().await;
    let (s, _) = call(
        &app,
        "PUT",
        "/db/_design/v",
        Some(json!({"validate_doc_update": "function(n, o) { if (n.meta && typeof n.meta.subjects !== 'number') throw({forbidden: 'subjects must be a number'}); }"})),
    )
    .await;
    assert_eq!(s, 201);
    let (s, v) = call(&app, "PATCH", "/db/ds1", Some(json!({"meta": {"subjects": "many"}}))).await;
    assert_eq!((s, v["error"].as_str()), (403, Some("forbidden")));
    // increments without a revision, all at once: none lost
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..5 {
                let (s, v) = send(
                    &app,
                    "PATCH",
                    "/db/ds1",
                    "application/json-patch+json",
                    Some(json!([{"op": "incr", "path": "/count", "value": 1}])),
                )
                .await;
                assert_eq!(s, 201, "{v}");
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let (_, d) = call(&app, "GET", "/db/ds1", None).await;
    assert_eq!(d["count"], 40);
}

const JP: &str = "application/json-patch+json";

/// Malformed patches, paths that are not there, operations on the whole document, and the
/// edges of each operation: refused with a reason, the document unchanged.
#[tokio::test]
async fn patch_errors_and_edges() {
    let app = setup().await;
    call(
        &app,
        "PUT",
        "/db/n",
        Some(json!({"a": {"1": "one", "b": [1, 2]}, "x": 9223372036854775807i64, "s": "t", "f": 1.5})),
    )
    .await;
    let jp = |ops: Value| {
        let app = app.clone();
        async move { send(&app, "PATCH", "/db/n", JP, Some(ops)).await }
    };
    // refused, each with a 400 or 409
    for (ops, status) in [
        (json!({"op": "add"}), 400),
        (json!([3]), 400),
        (json!([{"path": "/a"}]), 400),
        (json!([{"op": "add"}]), 400),
        (json!([{"op": "add", "path": "/z"}]), 400),
        (json!([{"op": "move", "path": "/z"}]), 400),
        (json!([{"op": "nonesuch", "path": "/z", "value": 1}]), 400),
        (json!([{"op": "add", "path": "a", "value": 1}]), 400),
        (json!([{"op": "add", "path": "", "value": {}}]), 400),
        (json!([{"op": "remove", "path": ""}]), 400),
        (json!([{"op": "replace", "path": "", "value": {}}]), 400),
        (json!([{"op": "add", "path": "/nope/deeper", "value": 1}]), 409),
        (json!([{"op": "add", "path": "/a/b/9", "value": 1}]), 409),
        (json!([{"op": "remove", "path": "/nope"}]), 409),
        (json!([{"op": "remove", "path": "/a/b/5"}]), 409),
        (json!([{"op": "replace", "path": "/nope", "value": 1}]), 409),
        (json!([{"op": "move", "from": "/a", "path": "/a/c"}]), 400),
        (json!([{"op": "copy", "from": "/nope", "path": "/c"}]), 409),
        (json!([{"op": "test", "path": "/s", "value": "u"}]), 412),
        (json!([{"op": "test", "path": "/nope", "value": 1}]), 412),
        (json!([{"op": "incr", "path": "/s", "value": 1}]), 409),
        (json!([{"op": "incr", "path": "/f", "value": "x"}]), 400),
        (json!([{"op": "add", "path": "/s/x", "value": 1}]), 409),
    ] {
        let (s, v) = jp(ops.clone()).await;
        assert_eq!(s, status, "{ops}: {v}");
    }
    let (_, before) = call(&app, "GET", "/db/n", None).await;
    assert_eq!(before["_rev"].as_str().unwrap().split('-').next(), Some("1"));
    // what works: members named by digits, "-" on an object, ~ escapes, incr overflowing
    // into a float, adding a missing number by incr, copy, move, test of an object
    let (s, v) = jp(json!([
        {"op": "replace", "path": "/a/1", "value": "uno"},
        {"op": "add", "path": "/a/-", "value": "dash"},
        {"op": "add", "path": "/a~1b~0c", "value": 1},
        {"op": "incr", "path": "/x", "value": 1},
        {"op": "incr", "path": "/f", "value": 0.25},
        {"op": "incr", "path": "/new", "value": 5},
        {"op": "copy", "from": "/a/b", "path": "/b2"},
        {"op": "move", "from": "/b2/0", "path": "/first"},
        {"op": "test", "path": "/a/b", "value": [1, 2]},
        {"op": "add", "path": "/a/b/0", "value": 0},
        {"op": "remove", "path": "/a/b/1"}
    ]))
    .await;
    assert_eq!(s, 201, "{v}");
    let (_, d) = call(&app, "GET", "/db/n", None).await;
    assert_eq!(d["a"]["1"], "uno");
    assert_eq!(d["a"]["-"], "dash");
    assert_eq!(d["a/b~c"], 1);
    assert!(d["x"].is_f64(), "{d}");
    assert_eq!(d["f"], 1.75);
    assert_eq!(d["new"], 5);
    assert_eq!(d["b2"], json!([2]));
    assert_eq!(d["first"], 1);
    assert_eq!(d["a"]["b"], json!([0, 2]));
    // merge patches: an object only; null removes; nested objects merge
    let (s, _) = send(&app, "PATCH", "/db/n", "application/merge-patch+json", Some(json!([1]))).await;
    assert_eq!(s, 400);
    let (s, _) = send(
        &app,
        "PATCH",
        "/db/n",
        "application/merge-patch+json",
        Some(json!({"a": {"1": null, "z": {"y": 1}}, "s": null})),
    )
    .await;
    assert_eq!(s, 201);
    let (_, d) = call(&app, "GET", "/db/n", None).await;
    assert!(d["a"].get("1").is_none() && d.get("s").is_none());
    assert_eq!(d["a"]["z"]["y"], 1);
    // a stale revision, by rev= or If-Match: a conflict
    let (s, _) = send(
        &app,
        "PATCH",
        &format!("/db/n?rev={}", before["_rev"].as_str().unwrap()),
        JP,
        Some(json!([{"op": "add", "path": "/q", "value": 1}])),
    )
    .await;
    assert_eq!(s, 409);
    let req = Request::builder()
        .method("PATCH")
        .uri("/db/n")
        .header("content-type", JP)
        .header("if-match", before["_rev"].as_str().unwrap())
        .body(Body::from(json!([{"op": "add", "path": "/q", "value": 1}]).to_string()))
        .unwrap();
    assert_eq!(app.clone().oneshot(req).await.unwrap().status().as_u16(), 409);
    // a document that is not there, a local one, a deleted one
    assert_eq!(send(&app, "PATCH", "/db/missing", JP, Some(json!([]))).await.0, 404);
    call(&app, "PUT", "/db/_local/l", Some(json!({"a": 1}))).await;
    assert_eq!(send(&app, "PATCH", "/db/_local/l", JP, Some(json!([]))).await.0, 405);
    // _jpath writes: create=true makes the way; a bad path; other methods
    let (s, v) = call(&app, "PUT", "/db/n/_jpath/$.deep.er.est?create=true", Some(json!(7))).await;
    assert_eq!(s, 201, "{v}");
    let (_, d) = call(&app, "GET", "/db/n", None).await;
    assert_eq!(d["deep"]["er"]["est"], 7);
    assert_eq!(call(&app, "PUT", "/db/n/_jpath/$.no.way", Some(json!(1))).await.0, 409);
    assert_eq!(call(&app, "PUT", "/db/n/_jpath/notapath", Some(json!(1))).await.0, 400);
    assert_eq!(call(&app, "DELETE", "/db/n/_jpath/$.deep.er", None).await.0, 201);
    assert_eq!(call(&app, "DELETE", "/db/n/_jpath/$.deep.er", None).await.0, 409);
    assert_eq!(call(&app, "POST", "/db/n/_jpath/$.deep", Some(json!(1))).await.0, 405);
}
