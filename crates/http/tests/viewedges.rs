//! Views on documents read whole (with attachments, or large): JavaScript maps and Mango
//! json indexes alike; malformed view definitions, map functions that fail, cleanup.

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn b64(s: &str) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, s)
}

#[tokio::test]
async fn documents_read_whole() {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", None).await;
    // large documents with attachments and N-D arrays, and small plain ones
    for i in 0..6 {
        let mut d = json!({"kind": if i % 2 == 0 { "a" } else { "b" }, "n": i, "meta": {"site": format!("s{}", i % 3)},
                           "blob": "x".repeat(70_000)});
        if i < 3 {
            d["_attachments"] = json!({"f.txt": {"content_type": "text/plain", "data": b64("hello")}});
            d["vol"] = json!({"_ArrayType_": "uint8", "_ArraySize_": [3], "_ArrayData_": [1, 2, 3]});
        }
        let (s, v) = call(&app, "PUT", &format!("/db/d{i}"), Some(d)).await;
        assert_eq!(s, 201, "{v}");
    }
    call(
        &app,
        "PUT",
        "/db/small",
        Some(json!({"kind": "a", "n": 99, "meta": {"site": "s9"}})),
    )
    .await;
    let ddoc = json!({"views": {
        "by_kind": {"map": "function(d) { if (d.kind) emit([d.kind, d.n], d.meta.site); }", "reduce": "_count"},
        "throws": {"map": "function(d) { if (d.n == 1) throw 'no'; if (d.n !== undefined) emit(d.n, null); }"},
        "atts": {"map": "function(d) { if (d._attachments) emit(Object.keys(d._attachments)[0], d.vol ? 1 : 0); }"}
    }});
    assert_eq!(call(&app, "PUT", "/db/_design/v", Some(ddoc)).await.0, 201);
    let (_, v) = call(&app, "GET", "/db/_design/v/_view/by_kind?reduce=false", None).await;
    assert_eq!(v["total_rows"], 7, "{v}");
    assert_eq!(v["rows"][0]["key"], json!(["a", 0]));
    assert_eq!(v["rows"][0]["value"], "s0");
    let (_, v) = call(&app, "GET", "/db/_design/v/_view/by_kind?group_level=1", None).await;
    assert_eq!(
        v["rows"],
        json!([{"key": ["a"], "value": 4}, {"key": ["b"], "value": 3}])
    );
    // a map function that throws leaves that document out of its view only
    let (_, v) = call(&app, "GET", "/db/_design/v/_view/throws", None).await;
    assert_eq!(v["total_rows"], 6, "{v}");
    let (_, v) = call(&app, "GET", "/db/_design/v/_view/atts", None).await;
    assert_eq!(v["total_rows"], 3, "{v}");
    assert_eq!(v["rows"][0]["key"], "f.txt");
    // a Mango json index on nested fields, a partial one
    let (s, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"index": {"fields": ["meta.site", "n"]}, "name": "site", "ddoc": "m"})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"index": {"fields": ["n"], "partial_filter_selector": {"kind": "b"}}, "name": "bs", "ddoc": "m2"})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"meta.site": "s0", "n": {"$gte": 0}}, "fields": ["_id"], "use_index": "m"})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"], json!([{"_id": "d0"}, {"_id": "d3"}]));
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"kind": "b", "n": {"$gt": 0}}, "fields": ["_id"], "use_index": "m2"})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"].as_array().unwrap().len(), 3, "{v}");
    // an edit and a deletion follow into every view
    let (_, d0) = call(&app, "GET", "/db/d0", None).await;
    let mut d0 = d0;
    d0["kind"] = json!("b");
    call(&app, "PUT", "/db/d0", Some(d0)).await;
    let (_, d5) = call(&app, "GET", "/db/d5", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/d5?rev={}", d5["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    let (_, v) = call(&app, "GET", "/db/_design/v/_view/by_kind?group_level=1", None).await;
    assert_eq!(
        v["rows"],
        json!([{"key": ["a"], "value": 3}, {"key": ["b"], "value": 3}])
    );
}

#[tokio::test]
async fn malformed_views_and_failing_maps() {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", None).await;
    call(&app, "PUT", "/db/a", Some(json!({"n": 1}))).await;
    for (name, views) in [
        ("notobject", json!({"v": 3})),
        ("nomap", json!({"v": {"reduce": "_count"}})),
        ("mapnotstring", json!({"v": {"map": 3}})),
        ("reducenotstring", json!({"v": {"map": "function(d) {}", "reduce": 3}})),
    ] {
        let (s, v) = call(
            &app,
            "PUT",
            &format!("/db/_design/{name}"),
            Some(json!({"views": views})),
        )
        .await;
        assert_eq!(s, 400, "{name}: {v}");
    }
    // a map that does not compile: the query says so
    let (s, _) = call(
        &app,
        "PUT",
        "/db/_design/bad",
        Some(json!({"views": {"v": {"map": "function(d) { emit(d.n, "}}})),
    )
    .await;
    if s == 201 {
        let (s, v) = call(&app, "GET", "/db/_design/bad/_view/v", None).await;
        assert!(s >= 400, "{v}");
    }
    // no views: not found
    call(&app, "PUT", "/db/_design/none", Some(json!({"language": "javascript"}))).await;
    assert_eq!(call(&app, "GET", "/db/_design/none/_view/v", None).await.0, 404);
    // cleanup of indexes no design document uses
    call(
        &app,
        "PUT",
        "/db/_design/w",
        Some(json!({"views": {"v": {"map": "function(d) { emit(d.n, null); }"}}})),
    )
    .await;
    call(&app, "GET", "/db/_design/w/_view/v", None).await;
    let (_, w) = call(&app, "GET", "/db/_design/w", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/_design/w?rev={}", w["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(call(&app, "POST", "/db/_view_cleanup", Some(json!({}))).await.0, 202);
    assert_eq!(call(&app, "GET", "/db/_view_cleanup", None).await.0, 405);
}
