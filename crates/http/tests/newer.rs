//! CouchDB endpoints newer than 3.5, or small ones: `_index_info` as CouchDB `main` answers it,
//! `_purged_infos_limit`, `_reload_query_servers`, `_time_seq` and `_changes?since=<time>`.

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct T {
    app: axum::Router,
}

impl T {
    fn new() -> T {
        T {
            app: router(Couch::in_memory()),
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, v)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", path, None).await
    }
    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        self.call("PUT", path, Some(body)).await
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call("POST", path, Some(body)).await
    }
}

fn ddocs(v: &Value) -> Vec<String> {
    v["view_indexes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ddoc"].as_str().unwrap().to_string())
        .collect()
}

async fn paging_ddocs(t: &T) {
    t.put("/db", json!(null)).await;
    for id in ["_design/a", "_design/b", "_design/c"] {
        let (s, _) = t
            .put(
                &format!("/db/{id}"),
                json!({"views": {"all": {"map": "function(doc) { emit(doc._id, null); }"}}}),
            )
            .await;
        assert_eq!(s, 201);
    }
    t.put(
        "/db/_design/b2",
        json!({"filters": {"all": "function(doc) { return true; }"}}),
    )
    .await;
}

#[tokio::test]
async fn index_info_pages_like_design_docs() {
    let t = T::new();
    paging_ddocs(&t).await;
    let get = |q: &str| {
        let t = &t;
        let q = q.to_string();
        async move { t.get(&format!("/db/_index_info{q}")).await }
    };
    let (s, all) = get("").await;
    assert_eq!(s, 200, "{all}");
    let mut keys: Vec<&String> = all.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "bookmark",
            "nouveau_indexes",
            "search_indexes",
            "total_rows",
            "view_indexes"
        ]
    );
    assert_eq!(ddocs(&all), ["_design/a", "_design/b", "_design/c"]);
    assert_eq!(all["total_rows"], 4);
    assert_eq!(all["bookmark"], Value::Null);
    assert_eq!(all["view_indexes"][0]["views"], json!(["all"]));
    assert_eq!(all["view_indexes"][0]["ok"], true);
    assert!(all["view_indexes"][0]["info"].is_object());
    assert_eq!(ddocs(&get("?limit=1").await.1), ["_design/a"]);
    assert_eq!(ddocs(&get("?limit=3").await.1), ["_design/a", "_design/b"]);
    assert_eq!(ddocs(&get("?skip=1&limit=1").await.1), ["_design/b"]);
    assert_eq!(
        ddocs(&get("?startkey=%22_design/b%22").await.1),
        ["_design/b", "_design/c"]
    );
    assert_eq!(
        ddocs(&get("?endkey=%22_design/b%22&inclusive_end=false").await.1),
        ["_design/a"]
    );
    assert_eq!(
        ddocs(&get("?descending=true").await.1),
        ["_design/c", "_design/b", "_design/a"]
    );
    assert_eq!(ddocs(&get("?descending=true&limit=2").await.1), ["_design/c"]);
    let p1 = get("?limit=2").await.1;
    assert_eq!(p1["bookmark"], "_design/b2");
    let p2 = get("?limit=2&startkey=%22_design/b2%22").await.1;
    assert_eq!(
        (ddocs(&p2), p2["bookmark"].clone()),
        (vec!["_design/c".to_string()], Value::Null)
    );
    assert_eq!(get("?limit=0").await.1["bookmark"], "_design/a");
    assert_eq!(get("?descending=true&limit=2").await.1["bookmark"], "_design/b");
    // types
    let v = get("?type=view").await.1;
    assert_eq!(
        (v["search_indexes"].clone(), v["nouveau_indexes"].clone()),
        (json!([]), json!([]))
    );
    assert_eq!(get("?type=search,nouveau").await.1["view_indexes"], json!([]));
    let (s, e) = get("?type=foo").await;
    assert_eq!((s, e["error"].as_str()), (400, Some("query_parse_error")));
    assert_eq!(get("?limit=abc").await.1["error"], "query_parse_error");
    assert_eq!(t.put("/db/_index_info", json!({})).await.0, 405);
    assert_eq!(t.get("/db/_index_info/extra").await.0, 404);
    assert_eq!(t.get("/nodb/_index_info").await.0, 404);
    // keys, in the body or the query string
    let (s, k) = t
        .post(
            "/db/_index_info",
            json!({"keys": ["_design/c", "_design/a", "_design/nope"]}),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(ddocs(&k), ["_design/a", "_design/c"]);
    assert_eq!(
        (k["total_rows"].clone(), k["bookmark"].clone()),
        (json!(4), Value::Null)
    );
    let dd = t
        .post(
            "/db/_design_docs",
            json!({"keys": ["_design/c", "_design/a", "_design/nope"]}),
        )
        .await
        .1;
    assert_eq!(dd["total_rows"], 4);
    assert_eq!(ddocs(&get("?keys=%5B%22_design/b%22%5D").await.1), ["_design/b"]);
    let (s, e) = t.post("/db/_index_info", json!({"keys": "_design/a"})).await;
    assert_eq!(
        (s, e["reason"].as_str()),
        (400, Some("`keys` member must be an array."))
    );
    assert_eq!(t.post("/db/_index_info", json!({})).await.1, all);
    // the type in the body: a list
    let (s, b) = t.post("/db/_index_info", json!({"type": ["search"]})).await;
    assert_eq!((s, b["view_indexes"].clone()), (200, json!([])));
    for (bad, reason) in [
        (json!(["foo"]), "Invalid type: foo. Must be view, search or nouveau"),
        (json!([]), "`type` must not be empty"),
        (json!("view"), "`type` must be an array"),
    ] {
        let (s, e) = t.post("/db/_index_info", json!({"type": bad})).await;
        assert_eq!((s, e["reason"].as_str()), (400, Some(reason)));
    }
    // the query string's type wins over the body's
    let r = t
        .post(
            "/db/_index_info?type=view&limit=1",
            json!({"type": ["search"], "limit": 2}),
        )
        .await
        .1;
    assert_eq!(ddocs(&r), ["_design/a"]);
    // a cap on design documents per request
    t.put(
        "/_node/_local/_config/chttpd/max_ddoc_number_for_index_info_req",
        json!("2"),
    )
    .await;
    let (s, e) = get("").await;
    assert_eq!((s, e["reason"].as_str()), (400, Some("too_many_design_docs")));
    assert_eq!(ddocs(&get("?limit=2").await.1), ["_design/a", "_design/b"]);
    let (s, e) = t
        .post(
            "/db/_index_info",
            json!({"keys": ["_design/a", "_design/b", "_design/c"]}),
        )
        .await;
    assert_eq!((s, e["reason"].as_str()), (400, Some("too_many_keys")));
}

#[tokio::test]
async fn index_info_of_mango_and_search_indexes() {
    let t = T::new();
    t.put("/db", json!(null)).await;
    let (s, _) = t
        .post(
            "/db/_index",
            json!({"index": {"fields": ["integer"]}, "name": "by-integer", "type": "json"}),
        )
        .await;
    assert_eq!(s, 200);
    t.put(
        "/db/_design/lib",
        json!({
            "indexes": {"strings": {"index": "function(doc) { if (doc.string) index('string', doc.string); }"}}
        }),
    )
    .await;
    let v = t.get("/db/_index_info").await.1;
    let mango = &v["view_indexes"][0];
    assert_eq!(mango["views"], json!(["by-integer"]));
    assert_eq!(mango["info"]["language"], "query");
    assert_eq!(v["search_indexes"][0]["name"], "strings");
    assert_eq!(v["search_indexes"][0]["ok"], true);
}

#[tokio::test]
async fn purged_infos_limit() {
    let t = T::new();
    t.put("/db", json!(null)).await;
    assert_eq!(t.get("/db/_purged_infos_limit").await, (200, json!(1000)));
    assert_eq!(
        t.put("/db/_purged_infos_limit", json!(2)).await,
        (200, json!({"ok": true}))
    );
    assert_eq!(t.get("/db/_purged_infos_limit").await.1, json!(2));
    let (s, e) = t.put("/db/_purged_infos_limit", json!(0)).await;
    assert_eq!(
        (s, e["reason"].as_str()),
        (400, Some("`purged_infos_limit` must be positive integer"))
    );
    assert_eq!(t.put("/db/_purged_infos_limit", json!("x")).await.0, 400);
    assert_eq!(t.post("/db/_purged_infos_limit", json!(1)).await.0, 405);
    // a view sees purges, and compaction keeps the newest 2 purge requests
    t.put(
        "/db/_design/d",
        json!({"views": {"v": {"map": "function(doc) { emit(doc._id, null); }"}}}),
    )
    .await;
    for i in 0..5 {
        let (_, r) = t.put(&format!("/db/d{i}"), json!({"i": i})).await;
        assert_eq!(t.get("/db/_design/d/_view/v").await.1["total_rows"], json!(i + 1));
        let rev = r["rev"].clone();
        let _ = rev;
    }
    for i in 0..4 {
        let rev = t.get(&format!("/db/d{i}")).await.1["_rev"].clone();
        t.post("/db/_purge", json!({ format!("d{i}"): [rev] })).await;
    }
    assert_eq!(t.post("/db/_compact", json!({})).await.0, 202);
    for _ in 0..200 {
        if t.get("/db").await.1["compact_running"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let infos = t.get("/db/_purged_infos").await.1;
    assert_eq!(infos["purged_infos"].as_array().map(Vec::len), Some(2), "{infos}");
    // the view, behind the purges compaction dropped, is built again: one document left
    let r = t.get("/db/_design/d/_view/v").await.1;
    assert_eq!(r["total_rows"], 1, "{r}");
}

#[tokio::test]
async fn reload_query_servers() {
    let t = T::new();
    assert_eq!(
        t.post("/_reload_query_servers", json!({})).await,
        (200, json!({"ok": true}))
    );
    assert_eq!(t.get("/_reload_query_servers").await.0, 405);
}

#[tokio::test]
async fn time_seq_and_changes_since_a_time() {
    let t = T::new();
    t.put("/db?q=2", json!(null)).await;
    for i in 0..6 {
        t.put(&format!("/db/d{i}"), json!({})).await;
    }
    let (s, v) = t.get("/db/_time_seq").await;
    assert_eq!(s, 200, "{v}");
    let ranges = v["time_seq"].as_object().unwrap();
    assert_eq!(ranges.len(), 2);
    let mut total = 0;
    for (range, nodes) in ranges {
        assert_eq!(range.len(), 17, "{range}");
        for (_, bins) in nodes.as_object().unwrap() {
            for b in bins.as_array().unwrap() {
                let at = b[0].as_str().unwrap();
                assert!(at.len() == 20 && at.ends_with(":00:00Z"), "{at}");
                total += b[1].as_u64().unwrap();
            }
        }
    }
    assert_eq!(total, 6);
    // changes from an hour ago: all of them; from the future: none
    let past = fairdb_db::time::iso(fairdb_db::time::now_ms() - 3_600_000);
    let past = format!("{}Z", &past[..19]);
    let (s, c) = t.get(&format!("/db/_changes?since={past}")).await;
    assert_eq!(s, 200, "{c}");
    assert_eq!(c["results"].as_array().unwrap().len(), 6);
    let future = fairdb_db::time::iso(fairdb_db::time::now_ms() + 86_400_000);
    let future = format!("{}Z", &future[..19]);
    assert_eq!(
        t.get(&format!("/db/_changes?since={future}")).await.1["results"],
        json!([])
    );
    assert_eq!(
        t.get(&format!("/db/_changes?since_time={past}")).await.1["results"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    // forgotten
    assert_eq!(
        t.call("DELETE", "/db/_time_seq", None).await,
        (200, json!({"ok": true}))
    );
    let v = t.get("/db/_time_seq").await.1;
    for (_, nodes) in v["time_seq"].as_object().unwrap() {
        for (_, bins) in nodes.as_object().unwrap() {
            assert_eq!(bins, &json!([]));
        }
    }
    assert_eq!(t.call("PUT", "/db/_time_seq", Some(json!({}))).await.0, 405);
}
