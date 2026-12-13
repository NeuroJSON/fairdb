//! Mango (_index, _find, _explain) and _changes filters, after CouchDB's src/mango/test.

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use lounge_http::{router, Couch};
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

async fn setup() -> axum::Router {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", None).await;
    let users = [
        ("alice", 31, "boston", true),
        ("bob", 25, "austin", false),
        ("carol", 42, "boston", true),
        ("dave", 25, "denver", true),
        ("erin", 37, "austin", false),
        ("frank", 50, "boston", false),
    ];
    let docs: Vec<Value> = users
        .iter()
        .map(|(n, a, c, m)| json!({"_id": n, "name": n, "age": a, "city": c, "manager": m, "tags": [c, if *m { "lead" } else { "ic" }]}))
        .collect();
    call(&app, "POST", "/db/_bulk_docs", Some(json!({"docs": docs}))).await;
    app
}

fn names(v: &Value) -> Vec<String> {
    v["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["_id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn indexes_and_find() {
    let app = setup().await;
    let (s, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"index": {"fields": ["age"]}, "name": "age-idx", "ddoc": "ages"})),
    )
    .await;
    assert_eq!(
        (s, v["result"].as_str(), v["id"].as_str()),
        (200, Some("created"), Some("_design/ages"))
    );
    let (_, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"index": {"fields": ["age"]}, "name": "age-idx", "ddoc": "ages"})),
    )
    .await;
    assert_eq!(v["result"], "exists");
    call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"index": {"fields": ["city", "age"]}, "name": "city-age"})),
    )
    .await;
    let (_, v) = call(&app, "GET", "/db/_index", None).await;
    assert_eq!(v["total_rows"], 3);
    assert_eq!(v["indexes"][0]["name"], "_all_docs");

    // a range on the indexed field, in index order
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gt": 30}}, "execution_stats": true})),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(names(&v), ["alice", "erin", "carol", "frank"]);
    assert!(v.get("warning").is_none());
    assert_eq!(v["execution_stats"]["results_returned"], 4);
    assert_eq!(
        v["execution_stats"]["total_docs_examined"], 4,
        "only the range was read"
    );
    // equality on the first field, range on the second, sorted descending, fields projected
    let (_, v) = call(&app, "POST", "/db/_find", Some(json!({
        "selector": {"city": "boston", "age": {"$gte": 31}}, "sort": [{"city": "desc"}, {"age": "desc"}], "fields": ["name", "age"]}))).await;
    assert_eq!(
        v["docs"],
        json!([{"name": "frank", "age": 50}, {"name": "carol", "age": 42}, {"name": "alice", "age": 31}])
    );
    // more conditions than the index covers are still applied
    let (_, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$lt": 40}, "manager": true, "tags": {"$elemMatch": {"$eq": "lead"}}}})),
    )
    .await;
    assert_eq!(names(&v), ["dave", "alice"]);
    // limit, skip, bookmark
    let (_, p1) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gte": 0}}, "limit": 2})),
    )
    .await;
    assert_eq!(names(&p1), ["bob", "dave"]);
    let bm = p1["bookmark"].as_str().unwrap().to_string();
    let (_, p2) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gte": 0}}, "limit": 2, "bookmark": bm})),
    )
    .await;
    assert_eq!(names(&p2), ["alice", "erin"]);
    let (_, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gte": 0}}, "limit": 2, "skip": 3})),
    )
    .await;
    assert_eq!(names(&v), ["erin", "carol"]);
    // explain
    let (_, v) = call(
        &app,
        "POST",
        "/db/_explain",
        Some(json!({"selector": {"city": "austin", "age": {"$lt": 30}}})),
    )
    .await;
    assert_eq!(v["index"]["name"], "city-age");
    assert_eq!(v["mrargs"]["start_key"], json!(["austin"]));
    assert_eq!(v["mrargs"]["end_key"], json!(["austin", 30]));
}

#[tokio::test]
async fn without_an_index() {
    let app = setup().await;
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"name": {"$regex": "^[a-c]"}}})),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(names(&v), ["alice", "bob", "carol"]);
    assert!(v["warning"].as_str().unwrap().contains("No matching index"));
    // _id ranges go through _all_docs; sorting by _id needs no index
    let (_, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"_id": {"$gt": "c"}}, "sort": [{"_id": "desc"}], "limit": 2})),
    )
    .await;
    assert_eq!(names(&v), ["frank", "erin"]);
    let (_, p1) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"manager": false}, "limit": 1})),
    )
    .await;
    let (_, p2) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"manager": false}, "limit": 5, "bookmark": p1["bookmark"]})),
    )
    .await;
    assert_eq!(
        (names(&p1), names(&p2)),
        (vec!["bob".to_string()], vec!["erin".to_string(), "frank".to_string()])
    );
    // errors
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gt": 1}}, "sort": ["age"]})),
    )
    .await;
    assert_eq!((s, v["error"].as_str()), (400, Some("no_usable_index")));
    assert_eq!(call(&app, "POST", "/db/_find", Some(json!({}))).await.0, 400);
    assert_eq!(
        call(
            &app,
            "POST",
            "/db/_find",
            Some(json!({"selector": {"a": {"$nope": 1}}}))
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(&app, "POST", "/db/_find", Some(json!({"selector": {}, "limit": -1})))
            .await
            .0,
        400
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/db/_find",
            Some(json!({"selector": {}, "sort": [{"a": "asc"}, {"b": "desc"}]}))
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(&app, "POST", "/db/_index", Some(json!({"index": {"fields": []}})))
            .await
            .0,
        400
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/db/_index",
            Some(json!({"index": {"fields": ["a"]}, "type": "text"}))
        )
        .await
        .0,
        400
    );
}

#[tokio::test]
async fn partial_indexes_and_deletion() {
    let app = setup().await;
    call(&app, "POST", "/db/_index", Some(json!({"index": {"fields": ["age"], "partial_filter_selector": {"manager": true}}, "ddoc": "p", "name": "mgr"}))).await;
    // not chosen without use_index (it may miss documents)
    let (_, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gt": 0}}})),
    )
    .await;
    assert!(v["warning"].is_string());
    assert_eq!(names(&v).len(), 6);
    let (_, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"age": {"$gt": 0}}, "use_index": ["p", "mgr"]})),
    )
    .await;
    assert_eq!(names(&v), ["dave", "alice", "carol"]);
    // a use_index that cannot serve the query falls back, with a warning
    let (_, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"city": "x"}, "use_index": "p"})),
    )
    .await;
    assert!(v["warning"].as_str().unwrap().contains("was not used"));
    assert_eq!(call(&app, "DELETE", "/db/_index/p/json/mgr", None).await.0, 200);
    assert_eq!(call(&app, "DELETE", "/db/_index/p/json/mgr", None).await.0, 404);
    let (_, v) = call(&app, "GET", "/db/_index", None).await;
    assert_eq!(v["total_rows"], 1);
}

#[tokio::test]
async fn changes_filters() {
    let app = setup().await;
    let ids = |v: &Value| {
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let (_, v) = call(
        &app,
        "POST",
        "/db/_changes?filter=_selector",
        Some(json!({"selector": {"city": "austin"}})),
    )
    .await;
    // (a feed of several shards lists them shard by shard)
    let mut got = ids(&v);
    got.sort();
    assert_eq!(got, ["bob", "erin"]);
    call(
        &app,
        "PUT",
        "/db/_design/f",
        Some(json!({
            "filters": {"older": "function(doc, req) { return doc.age > Number(req.query.min); }"},
            "views": {"boston": {"map": "function(doc) { if (doc.city == 'boston') emit(doc._id); }"}}
        })),
    )
    .await;
    let (_, v) = call(&app, "GET", "/db/_changes?filter=f/older&min=40", None).await;
    assert_eq!(ids(&v), ["carol", "frank"]);
    let (_, v) = call(&app, "GET", "/db/_changes?filter=_view&view=f/boston", None).await;
    assert_eq!(ids(&v), ["alice", "carol", "frank"]);
    assert_eq!(call(&app, "GET", "/db/_changes?filter=f/nope", None).await.0, 404);
    assert_eq!(call(&app, "GET", "/db/_changes?filter=nope", None).await.0, 400);
    assert_eq!(call(&app, "GET", "/db/_changes?filter=_selector", None).await.0, 400);
}

/// A scan over runs of documents matched side by side: matches in id order across runs,
/// pages that follow on, design and deleted documents left out, early stopping as before.
#[tokio::test]
async fn scan_in_parallel_runs_keeps_order() {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/p", None).await;
    let docs: Vec<Value> = (0..700)
        .rev()
        .map(|i| json!({"_id": format!("d{i:04}"), "n": i, "o": {"k": i % 7}}))
        .collect();
    call(&app, "POST", "/p/_bulk_docs", Some(json!({"docs": docs}))).await;
    call(&app, "PUT", "/p/_design/x", Some(json!({"n": 3}))).await;
    // deleted documents do not match
    for i in [3, 300, 699] {
        let (_, d) = call(&app, "GET", &format!("/p/d{i:04}"), None).await;
        let rev = d["_rev"].as_str().unwrap().to_string();
        call(&app, "DELETE", &format!("/p/d{i:04}?rev={rev}"), None).await;
    }
    let want: Vec<String> = (0..700)
        .filter(|i| i % 3 == 0 && ![3, 300, 699].contains(i))
        .map(|i| format!("d{i:04}"))
        .collect();
    // pages of 40, by bookmark
    let mut got = Vec::new();
    let mut bookmark = Value::Null;
    loop {
        let mut body = json!({"selector": {"n": {"$mod": [3, 0]}}, "fields": ["_id", "o.k"], "limit": 40});
        if !bookmark.is_null() {
            body["bookmark"] = bookmark.clone();
        }
        let (s, v) = call(&app, "POST", "/p/_find", Some(body)).await;
        assert_eq!(s, 200, "{v}");
        let page = v["docs"].as_array().unwrap();
        if page.is_empty() {
            break;
        }
        for d in page {
            let id = d["_id"].as_str().unwrap();
            let n: usize = id[1..].parse().unwrap();
            assert_eq!(d["o"]["k"], json!(n % 7), "{d}");
            got.push(id.to_string());
        }
        bookmark = v["bookmark"].clone();
    }
    assert_eq!(got, want);
    // the scan stops after the match wanted: examined up to it (and one more)
    let (_, v) = call(
        &app,
        "POST",
        "/p/_find",
        Some(json!({"selector": {"n": {"$gte": 10}}, "limit": 5, "execution_stats": true})),
    )
    .await;
    assert_eq!(names_of(&v), ["d0010", "d0011", "d0012", "d0013", "d0014"]);
    assert_eq!(v["execution_stats"]["total_docs_examined"], 15);
    // descending, whole documents
    let (_, v) = call(
        &app,
        "POST",
        "/p/_find",
        Some(json!({"selector": {"_id": {"$gt": "d0690"}}, "sort": [{"_id": "desc"}], "limit": 3})),
    )
    .await;
    assert_eq!(names_of(&v), ["d0698", "d0697", "d0696"]);
    assert_eq!(v["docs"][0]["n"], 698);
}

fn names_of(v: &Value) -> Vec<String> {
    v["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["_id"].as_str().unwrap().to_string())
        .collect()
}

/// Deleting indexes by kind, the text index that must be named, folder conditions'
/// parameters, and indexed fields holding array data (shown from the whole document).
#[tokio::test]
async fn find_index_edges() {
    let app = lounge_http::router(lounge_http::Couch::in_memory());
    let call = |m: &'static str, p: String, b: Option<serde_json::Value>| {
        let app = app.clone();
        async move {
            let req = axum::http::Request::builder()
                .method(m)
                .uri(p)
                .header("content-type", "application/json")
                .body(b.map_or(axum::body::Body::empty(), |v| axum::body::Body::from(v.to_string())))
                .unwrap();
            let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
            let s = resp.status().as_u16();
            let b = http_body_util::BodyExt::collect(resp.into_body())
                .await
                .unwrap()
                .to_bytes();
            (
                s,
                serde_json::from_slice::<serde_json::Value>(&b).unwrap_or(serde_json::Value::Null),
            )
        }
    };
    use serde_json::json;
    call("PUT", "/db".into(), None).await;
    for i in 0..4 {
        let d = json!({"_id": format!("f/{}/d{i}", i % 2), "tag": "x", "n": i,
                       "vol": {"_ArrayType_": "uint8", "_ArraySize_": [3], "_ArrayData_": [i, 2, 3]}});
        call("POST", "/db".into(), Some(d)).await;
    }
    // indexed fields holding array data: shown from the whole document
    call(
        "POST",
        "/db/_index".into(),
        Some(json!({"index": {"fields": ["tag", "n"]}, "ddoc": "j", "name": "j"})),
    )
    .await;
    let (s, v) = call(
        "POST",
        "/db/_find".into(),
        Some(
            json!({"selector": {"tag": "x", "n": {"$gte": 0}}, "fields": ["_id", "vol"], "limit": 2, "use_index": "j"}),
        ),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"].as_array().unwrap().len(), 2);
    assert!(v["docs"][0]["vol"].is_object(), "{v}");
    let (s, v) = call(
        "POST",
        "/db/_find".into(),
        Some(json!({"selector": {"n": {"$gte": 0}}, "fields": ["vol"]})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert!(v["docs"][0]["vol"].is_object(), "{v}");
    // folders: a delimiter and depth; refused forms
    let (s, v) = call(
        "POST",
        "/db/_find".into(),
        Some(json!({"selector": {}, "folder": "f", "delimiter": "/", "depth": 2, "fields": ["_id"]})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"].as_array().unwrap().len(), 4, "{v}");
    for bad in [
        json!({"selector": {}, "folder": "f", "delimiter": ""}),
        json!({"selector": {}, "folder": "f", "depth": 0}),
        json!({"selector": {}, "folder": "f", "depth": "x"}),
    ] {
        let (s, v) = call("POST", "/db/_find".into(), Some(bad.clone())).await;
        assert_eq!(s, 400, "{bad}: {v}");
    }
    // two text indexes: $text must name one
    for n in ["t1", "t2"] {
        call(
            "POST",
            "/db/_index".into(),
            Some(json!({"type": "text", "ddoc": n, "name": n, "index": {}})),
        )
        .await;
    }
    let (s, v) = call("POST", "/db/_find".into(), Some(json!({"selector": {"$text": "x"}}))).await;
    assert_eq!((s, v["error"].as_str()), (400, Some("multiple_text_indexes")), "{v}");
    // deleting by kind: text, json; a kind or index not there; methods
    assert_eq!(call("DELETE", "/db/_index/t1/text/t1".into(), None).await.0, 200);
    assert_eq!(call("DELETE", "/db/_index/_design/j/json/j".into(), None).await.0, 200);
    assert_eq!(call("DELETE", "/db/_index/t2/nouveau/t2".into(), None).await.0, 404);
    assert_eq!(call("DELETE", "/db/_index/t2/other/t2".into(), None).await.0, 404);
    assert_eq!(call("DELETE", "/db/_index/nope/json/x".into(), None).await.0, 404);
    assert_eq!(call("GET", "/db/_index/t2/text/t2".into(), None).await.0, 405);
    assert_eq!(call("PUT", "/db/_index".into(), None).await.0, 405);
}
