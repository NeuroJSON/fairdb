//! A server on a data directory, stopped and started again: search, Nouveau, view and
//! Mango text indexes kept on disk, found again and brought up to date; purges; large
//! documents indexed member by member.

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
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// A directory of its own under the temporary directory, removed when dropped.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("fairdb-ondisk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server(d: &Dir) -> axum::Router {
    router(
        Couch::new(Config {
            data_dir: Some(d.0.clone()),
            ..Default::default()
        })
        .unwrap(),
    )
}

async fn total(app: &axum::Router, path: &str) -> u64 {
    let (s, v) = call(app, "GET", path, None).await;
    assert_eq!(s, 200, "{path}: {v}");
    v["total_rows"].as_u64().unwrap_or_else(|| panic!("{path}: {v}"))
}

#[tokio::test]
async fn indexes_on_disk_survive_a_restart() {
    let d = Dir::new("indexes");
    let ddoc = json!({
        "indexes": {"t": {"index": "function(d) { if (d.title) { index('default', d.title); index('n', d.n, {store: true}); index('ok', d.ok); index('big', d.big || 0); } }"}},
        "nouveau": {"t": {"index": "function(d) { if (d.title) { index('text', 'title', d.title); index('double', 'n', d.n); } }"}},
        "views": {"v": {"map": "function(d) { if (d.title) emit(d.n, d.title); }", "reduce": "_count"}}
    });
    {
        let app = server(&d);
        assert_eq!(call(&app, "PUT", "/db", None).await.0, 201);
        let docs: Vec<Value> = (0..40)
            .map(|i| json!({"_id": format!("d{i:02}"), "title": format!("memory task {i}"), "n": i, "ok": i % 2 == 0, "big": 12345678901234567890u64}))
            .collect();
        call(&app, "POST", "/db/_bulk_docs", Some(json!({"docs": docs}))).await;
        assert_eq!(call(&app, "PUT", "/db/_design/s", Some(ddoc.clone())).await.0, 201);
        assert_eq!(total(&app, "/db/_design/s/_search/t?q=memory").await, 40);
        let (_, v) = call(&app, "GET", "/db/_design/s/_nouveau/t?q=title:memory", None).await;
        assert_eq!(v["total_hits"], 40, "{v}");
        let (_, v) = call(&app, "GET", "/db/_design/s/_view/v", None).await;
        assert_eq!(v["rows"][0]["value"], 40);
        // a Mango text index on two fields, and one with a partial filter
        let (s, v) = call(
            &app,
            "POST",
            "/db/_index",
            Some(json!({"type": "text", "name": "tt", "ddoc": "m",
                        "index": {"fields": [{"name": "title", "type": "string"}, {"name": "n", "type": "number"}]}})),
        )
        .await;
        assert_eq!(s, 200, "{v}");
        let (s, v) = call(
            &app,
            "POST",
            "/db/_index",
            Some(json!({"type": "text", "name": "even", "ddoc": "m2",
                        "index": {"partial_filter_selector": {"ok": true}}})),
        )
        .await;
        assert_eq!(s, 200, "{v}");
        let (s, v) = call(
            &app,
            "POST",
            "/db/_find",
            Some(json!({"selector": {"$text": "memory", "n": {"$lt": 10}}, "use_index": "m", "limit": 100})),
        )
        .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["docs"].as_array().unwrap().len(), 10, "{v}");
        let (s, v) = call(
            &app,
            "POST",
            "/db/_find",
            Some(json!({"selector": {"$text": "memory"}, "use_index": "m2", "limit": 100})),
        )
        .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["docs"].as_array().unwrap().len(), 20, "{v}");
    }
    // started again: the indexes are found on disk, and follow what changes next
    let app = server(&d);
    let (s, v) = call(&app, "GET", "/db/_design/s/_search_info/t", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["search_index"]["doc_count"], 40, "{v}");
    assert!(v["search_index"]["disk_size"].as_u64().unwrap() > 0, "{v}");
    let (s, v) = call(&app, "GET", "/db/_design/s/_nouveau_info/t", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=memory").await, 40);
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=n:%5B5%20TO%209%5D").await, 5);
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=ok:true").await, 20);
    let (_, d7) = call(&app, "GET", "/db/d07", None).await;
    let rev7 = d7["_rev"].as_str().unwrap().to_string();
    let mut d7 = d7;
    d7["title"] = json!("reward task");
    call(&app, "PUT", "/db/d07", Some(d7)).await;
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=memory").await, 39);
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=reward").await, 1);
    let (_, v) = call(&app, "GET", "/db/_design/s/_nouveau/t?q=title:reward", None).await;
    assert_eq!(v["total_hits"], 1, "{v}");
    let (_, v) = call(&app, "GET", "/db/_design/s/_view/v", None).await;
    assert_eq!(v["rows"][0]["value"], 40, "{v}");
    // a purge leaves the indexes
    let (_, d3) = call(&app, "GET", "/db/d03", None).await;
    let (s, v) = call(&app, "POST", "/db/_purge", Some(json!({"d03": [d3["_rev"]]}))).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=memory").await, 38);
    let (_, v) = call(&app, "GET", "/db/_design/s/_nouveau/t?q=title:memory", None).await;
    assert_eq!(v["total_hits"], 38, "{v}");
    let (_, v) = call(&app, "GET", "/db/_design/s/_view/v", None).await;
    assert_eq!(v["rows"][0]["value"], 39);
    let _ = rev7;
    // the Mango text indexes came back too
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"$text": "memory"}, "use_index": "m2", "limit": 100})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    // (d03, purged, was not even: the partial index has all 20 still)
    assert_eq!(v["docs"].as_array().unwrap().len(), 20, "{v}");
    // cleanup of indexes no design document uses
    call(
        &app,
        "DELETE",
        &format!("/db/_design/m2?rev={}", rev_of(&app, "/db/_design/m2").await),
        None,
    )
    .await;
    assert_eq!(call(&app, "POST", "/db/_search_cleanup", Some(json!({}))).await.0, 202);
    assert_eq!(call(&app, "POST", "/db/_nouveau_cleanup", Some(json!({}))).await.0, 202);
    assert_eq!(total(&app, "/db/_design/s/_search/t?q=memory").await, 38);
}

async fn rev_of(app: &axum::Router, path: &str) -> String {
    let (_, v) = call(app, "GET", path, None).await;
    v["_rev"].as_str().unwrap().to_string()
}

/// Documents larger than the lazy threshold are indexed from the members the function
/// reads, on disk and in memory alike.
#[tokio::test]
async fn large_documents_index_member_by_member() {
    let d = Dir::new("large");
    let app = server(&d);
    call(&app, "PUT", "/db", None).await;
    let docs: Vec<Value> = (0..12)
        .map(|i| {
            json!({"_id": format!("big{i}"), "name": format!("scan {i}"), "kind": if i % 3 == 0 { "anat" } else { "func" },
                   "blob": "z".repeat(100_000), "list": (0..2000).collect::<Vec<_>>()})
        })
        .collect();
    call(&app, "POST", "/db/_bulk_docs", Some(json!({"docs": docs}))).await;
    let ddoc = json!({
        "indexes": {"k": {"index": "function(d) { index('kind', d.kind, {store: true}); index('default', d.name); }"}},
        "nouveau": {"k": {"index": "function(d) { index('string', 'kind', d.kind); }"}}
    });
    call(&app, "PUT", "/db/_design/s", Some(ddoc)).await;
    assert_eq!(total(&app, "/db/_design/s/_search/k?q=kind:anat").await, 4);
    assert_eq!(total(&app, "/db/_design/s/_search/k?q=scan").await, 12);
    let (_, v) = call(&app, "GET", "/db/_design/s/_nouveau/k?q=kind:func", None).await;
    assert_eq!(v["total_hits"], 8, "{v}");
    // a stored field comes back from the index
    let (_, v) = call(&app, "GET", "/db/_design/s/_search/k?q=kind:anat&limit=1", None).await;
    assert_eq!(v["rows"][0]["fields"]["kind"], "anat", "{v}");
    // a Mango text index of one field reads only that member
    call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"type": "text", "index": {"fields": [{"name": "kind", "type": "string"}]}})),
    )
    .await;
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"$text": "anat"}, "fields": ["_id"]})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"].as_array().unwrap().len(), 4, "{v}");
}

/// The shard map (`/_node/_local/_dbs`): listed and read, malformed changes refused; a
/// database's shards and a shard sync.
#[tokio::test]
async fn shard_maps() {
    let d = Dir::new("shardmap");
    let app = server(&d);
    assert_eq!(call(&app, "PUT", "/db?q=4", None).await.0, 201);
    assert_eq!(call(&app, "PUT", "/one", None).await.0, 201);
    let (s, v) = call(&app, "GET", "/_node/_local/_dbs", None).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["rows"].as_array().unwrap().iter().any(|r| r["id"] == "db"), "{v}");
    let (s, map) = call(&app, "GET", "/_node/_local/_dbs/db", None).await;
    assert_eq!(s, 200, "{map}");
    assert_eq!(map["by_range"].as_object().unwrap().len(), 4, "{map}");
    let ranges: Vec<String> = map["by_range"].as_object().unwrap().keys().cloned().collect();
    let with = |f: &dyn Fn(&mut Value)| {
        let mut m = map.clone();
        f(&mut m);
        m
    };
    for (body, status) in [
        (
            with(&|m| m["by_range"] = json!({"00000000-7fffffff": ["node1@127.0.0.1"]})),
            400,
        ),
        (with(&|m| m["by_range"][&ranges[0]] = json!([])), 400),
        (with(&|m| m["by_range"][&ranges[0]] = json!(["nobody@nowhere"])), 400),
        (with(&|m| m["shard_suffix"] = json!([46, 49])), 400),
        (with(&|m| m["_rev"] = json!("1-00000000000000000000000000000000")), 409),
    ] {
        let (s, v) = call(&app, "PUT", "/_node/_local/_dbs/db", Some(body)).await;
        assert_eq!(s, status, "{v}");
    }
    assert_eq!(
        call(&app, "PUT", "/_node/_local/_dbs/nodb", Some(map.clone())).await.0,
        404
    );
    assert_eq!(call(&app, "GET", "/_node/_local/_dbs/nodb", None).await.0, 404);
    assert_eq!(call(&app, "DELETE", "/_node/_local/_dbs/db", None).await.0, 405);
    assert_eq!(call(&app, "POST", "/_node/_local/_dbs", Some(json!({}))).await.0, 405);
    assert_eq!(call(&app, "GET", "/_node/_local/_dbs/a/b", None).await.0, 404);
    // the same map again is accepted
    let (s, v) = call(&app, "PUT", "/_node/_local/_dbs/db", Some(map.clone())).await;
    assert!(s == 200 || s == 201, "{v}");
    // shards of each database; a sync
    let (_, v) = call(&app, "GET", "/db/_shards", None).await;
    assert_eq!(v["shards"].as_object().unwrap().len(), 4, "{v}");
    let (_, v) = call(&app, "GET", "/one/_shards/some/doc", None).await;
    assert_eq!(v["range"], "00000000-ffffffff", "{v}");
    assert_eq!(call(&app, "POST", "/db/_sync_shards", Some(json!({}))).await.0, 202);
    assert_eq!(call(&app, "GET", "/db/_sync_shards", None).await.0, 405);
    assert_eq!(call(&app, "PUT", "/db/_shards", None).await.0, 405);
}

/// Every `FAIRDB_FORMAT` file under `dir` but the directory's own.
fn index_markers(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            index_markers(&p, root, out);
        } else if p.file_name().is_some_and(|n| n == "FAIRDB_FORMAT") && p.parent() != Some(root) {
            out.push(p);
        }
    }
}

#[tokio::test]
async fn format_versions() {
    let d = Dir::new("format");
    let marker = d.0.join("FAIRDB_FORMAT");
    {
        let app = server(&d);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1\n");
        assert_eq!(call(&app, "PUT", "/db", None).await.0, 201);
        let (_, v) = call(&app, "GET", "/db", None).await;
        assert_eq!(v["fairdb_format"], 1, "{v}");
        assert_eq!(v["disk_format_version"], 8, "{v}");
        let ddoc = json!({"indexes": {"t": {"index": "function(d) { index('default', d.t); }"}}});
        call(&app, "PUT", "/db/_design/s", Some(ddoc)).await;
        call(&app, "PUT", "/db/a", Some(json!({"t": "hello"}))).await;
        assert_eq!(total(&app, "/db/_design/s/_search/t?q=hello").await, 1);
    }
    // a search index of another layout is built again
    let mut found = Vec::new();
    index_markers(&d.0, &d.0, &mut found);
    assert_eq!(found.len(), 1, "{found:?}");
    std::fs::write(&found[0], "0\n").unwrap();
    {
        let app = server(&d);
        assert_eq!(total(&app, "/db/_design/s/_search/t?q=hello").await, 1);
        assert_eq!(std::fs::read_to_string(&found[0]).unwrap(), "1\n");
    }
    // a directory written by a newer FairDB is not used
    std::fs::write(&marker, "2\n").unwrap();
    let e = Couch::new(Config {
        data_dir: Some(d.0.clone()),
        ..Default::default()
    })
    .err()
    .expect("a newer directory refused");
    assert!(e.to_string().contains("newer than this FairDB supports (1)"), "{e}");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "2\n");
}
