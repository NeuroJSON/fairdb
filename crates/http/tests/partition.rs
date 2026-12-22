//! Partitioned databases (CouchDB's partition_*_test.exs): ids, partition info and sizes,
//! `_partition/{p}/_all_docs`, views, Mango and search limited to a partition, placement by
//! partition in a database of shards.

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

    /// A partitioned database with 100 documents: even values in `foo`, odd in `bar`
    /// (partition_helpers.exs).
    async fn with_docs(&self, db: &str, q: u32) {
        assert_eq!(
            self.put(&format!("/{db}?partitioned=true&q={q}"), json!(null)).await.0,
            201
        );
        let docs: Vec<Value> = (1..=100)
            .map(|i| {
                let p = if i % 2 == 0 { "foo" } else { "bar" };
                let group = if i % 3 == 0 { "one" } else { "two" };
                json!({"_id": format!("{p}:{i}"), "value": i, "some": "field", "group": group})
            })
            .collect();
        assert_eq!(
            self.post(&format!("/{db}/_bulk_docs"), json!({ "docs": docs })).await.0,
            201
        );
    }
}

fn ids(v: &Value) -> Vec<String> {
    v["rows"]
        .as_array()
        .or_else(|| v["docs"].as_array())
        .unwrap()
        .iter()
        .map(|r| {
            r.get("id")
                .or_else(|| r.get("_id"))
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

fn partitions(v: &Value) -> Vec<String> {
    let mut p: Vec<String> = ids(v)
        .iter()
        .map(|i| i.split(':').next().unwrap().to_string())
        .collect();
    p.dedup();
    p
}

#[tokio::test]
async fn databases_and_ids() {
    let t = T::new();
    assert_eq!(t.put("/p?partitioned=true", json!(null)).await.0, 201);
    let (_, info) = t.get("/p").await;
    assert_eq!(info["props"], json!({"partitioned": true}));
    assert_eq!(t.put("/plain?partitioned=false", json!(null)).await.0, 201);
    assert_eq!(t.get("/plain").await.1["props"], json!({}));
    let (s, v) = t.put("/bad?partitioned=tru", json!(null)).await;
    assert_eq!(
        (s, v["reason"].as_str()),
        (400, Some("Invalid `partitioned` parameter"))
    );
    t.call("DELETE", "/_replicator", None).await;
    let (s, v) = t.put("/_replicator?partitioned=true", json!(null)).await;
    assert_eq!(s, 400);
    assert!(v["reason"]
        .as_str()
        .unwrap()
        .contains("Cannot partition a system database"));
    // ids
    assert_eq!(t.put("/p/my-partition:doc", json!({"a": 1})).await.0, 201);
    assert_eq!(t.get("/p/my-partition:doc").await.0, 200);
    let bad = |reason: &str| json!({"error": "illegal_docid", "reason": reason});
    assert_eq!(
        t.put("/p/not-partitioned", json!({})).await,
        (400, bad("Doc id must be of form partition:id"))
    );
    assert_eq!(
        t.put("/p/_bad:partitioned", json!({})).await,
        (400, bad("Only reserved document ids may start with underscore."))
    );
    assert_eq!(
        t.put("/p/bad:", json!({})).await,
        (400, bad("Document id must not be empty"))
    );
    assert_eq!(t.post("/p", json!({"_id": "nopart"})).await.0, 400);
    assert_eq!(t.post("/p", json!({"_id": "a:b"})).await.0, 201);
    assert_eq!(t.put("/p/_design/foo", json!({"stuff": "here"})).await.0, 201);
    assert_eq!(t.put("/p/_local/x", json!({})).await.0, 201);
    // a bad id fails a whole _bulk_docs
    assert_eq!(
        t.post("/p/_bulk_docs", json!({"docs": [{"_id": "foo:1"}, {"_id": "foo1"}]}))
            .await,
        (400, bad("Doc id must be of form partition:id"))
    );
    assert_eq!(t.get("/p/foo:1").await.0, 404);
    // _bulk_get: a row's error
    let (_, v) = t
        .post("/p/_bulk_get", json!({"docs": [{"id": "my-partition-post"}]}))
        .await;
    assert_eq!(v["results"][0]["docs"][0]["error"]["error"], "illegal_docid");
    assert_eq!(v["results"][0]["docs"][0]["error"]["rev"], Value::Null);
    // _purge
    let (s, v) = t
        .post(
            "/p/_purge",
            json!({"no_partition": ["1-967a00dff5e02add41819138abb3284d"]}),
        )
        .await;
    assert_eq!((s, v["error"].as_str()), (400, Some("illegal_docid")));
    // _partition on its own, and on a database that is not partitioned
    assert_eq!(t.get("/p/_partition").await.0, 400);
    assert_eq!(t.get("/plain/_partition/foo").await.0, 400);
    assert_eq!(t.get("/plain/_partition/foo/_all_docs").await.0, 400);
    let (s, v) = t.get("/p/_partition/_find").await;
    assert_eq!((s, v["error"].as_str()), (400, Some("illegal_partition")));
    assert!(v["reason"].as_str().unwrap().contains("Partition must not start"));
    assert_eq!(t.get("/p/_partition/foo/_changes").await.0, 404);
}

#[tokio::test]
async fn partition_info_and_sizes() {
    let t = T::new();
    t.put("/p?partitioned=true", json!(null)).await;
    let (s, v) = t.get("/p/_partition/none").await;
    assert_eq!(s, 200);
    assert_eq!(v["doc_count"], 0);
    assert_eq!(v["partition"], "none");
    assert_eq!(v["sizes"], json!({"active": 0, "external": 0}));
    let (_, r) = t.post("/p", json!({"_id": "foo:bar", "val": 42})).await;
    let one = t.get("/p/_partition/foo").await.1;
    assert_eq!(
        (one["doc_count"].as_u64(), one["doc_del_count"].as_u64()),
        (Some(1), Some(0))
    );
    assert!(one["sizes"]["external"].as_u64().unwrap() > 0);
    t.post("/p", json!({"_id": "foo:baz", "val": 24})).await;
    let two = t.get("/p/_partition/foo").await.1;
    assert!(two["sizes"]["external"].as_u64() > one["sizes"]["external"].as_u64());
    // deleted
    let rev = r["rev"].as_str().unwrap();
    assert_eq!(t.call("DELETE", &format!("/p/foo:bar?rev={rev}"), None).await.0, 200);
    let del = t.get("/p/_partition/foo").await.1;
    assert_eq!(
        (del["doc_count"].as_u64(), del["doc_del_count"].as_u64()),
        (Some(1), Some(1))
    );
    // an attachment's document; the database's external size is the partitions'
    t.put(
        "/p/bar:att",
        json!({"_attachments": {"foo.txt": {"content_type": "text/plain", "data": "VGhpcyBpcyBhIHRleHQ="}}}),
    )
    .await;
    let bar = t.get("/p/_partition/bar").await.1;
    assert_eq!(bar["doc_count"], 1);
    let foo = t.get("/p/_partition/foo").await.1;
    let db = t.get("/p").await.1;
    assert_eq!(
        db["sizes"]["external"].as_u64().unwrap(),
        bar["sizes"]["external"].as_u64().unwrap() + foo["sizes"]["external"].as_u64().unwrap()
    );
    assert!(db["sizes"]["active"].as_u64() >= bar["sizes"]["active"].as_u64());
}

#[tokio::test]
async fn size_limit() {
    let t = T::new();
    t.put("/p?partitioned=true", json!(null)).await;
    t.put("/_node/_local/_config/couchdb/max_partition_size", json!("10240"))
        .await;
    let docs: Vec<Value> = (1..=15)
        .map(|i| json!({"_id": format!("foo:{i:04}"), "value": " ".repeat(1024)}))
        .collect();
    t.post("/p/_bulk_docs", json!({ "docs": docs })).await;
    let (s, v) = t.post("/p", json!({"_id": "foo:bar", "value": "stuff"})).await;
    assert_eq!((s, v["error"].as_str()), (403, Some("partition_overflow")));
    let (s, v) = t.put("/p/foo:bar", json!({"value": "stuff"})).await;
    assert_eq!((s, v["error"].as_str()), (403, Some("partition_overflow")));
    let (s, v) = t
        .post(
            "/p/_bulk_docs",
            json!({"docs": [{"_id": "foo:bar"}, {"_id": "baz:bang"}]}),
        )
        .await;
    assert_eq!(s, 201);
    assert_eq!(v[0]["error"], "partition_overflow");
    assert_eq!(v[1]["ok"], true);
    // readable, deletable, shrinkable; other partitions and design documents unaffected
    let (s, doc) = t.get("/p/foo:0001").await;
    assert_eq!(s, 200);
    let mut smaller = doc.clone();
    smaller["value"] = json!("");
    assert_eq!(t.put("/p/foo:0001", smaller).await.0, 201);
    assert_eq!(t.post("/p", json!({"_id": "bar:foo", "value": "stuff"})).await.0, 201);
    assert_eq!(
        t.post("/p", json!({"_id": "_design/foo", "value": "stuff"})).await.0,
        201
    );
    // replicated into it
    let (s, _) = t
        .put(
            "/p/foo:bar?new_edits=false",
            json!({"_id": "foo:bar", "_rev": "1-23202479633c2b380f79507a776743d5", "value": "stuff"}),
        )
        .await;
    assert_eq!(s, 201);
    // a bigger limit lets it grow again
    t.put("/_node/_local/_config/couchdb/max_partition_size", json!("10240000"))
        .await;
    assert_eq!(t.post("/p", json!({"_id": "foo:more", "value": "stuff"})).await.0, 201);
}

#[tokio::test]
async fn all_docs_of_a_partition() {
    let t = T::new();
    t.with_docs("p", 1).await;
    let (s, v) = t.get("/p/_partition/foo/_all_docs").await;
    assert_eq!(s, 200);
    assert_eq!(partitions(&v), ["foo"]);
    assert_eq!(ids(&v).len(), 50);
    assert_eq!(partitions(&t.get("/p/_partition/bar/_all_docs").await.1), ["bar"]);
    assert_eq!(t.get("/p/_partition/_bar/_all_docs").await.0, 400);
    assert_eq!(t.get("/p/_partition//_all_docs").await.0, 400);
    let v = t
        .get("/p/_partition/foo/_all_docs?start_key=%22foo:12%22&end_key=%22foo:2%22")
        .await
        .1;
    assert_eq!(ids(&v).len(), 5);
    let v = t
        .post(
            "/p/_partition/foo/_all_docs",
            json!({"keys": ["foo:2", "foo:4", "foo:6"]}),
        )
        .await
        .1;
    assert_eq!(ids(&v), ["foo:2", "foo:4", "foo:6"]);
    let v = t.get("/p/_partition/foo/_all_docs?descending=true&limit=5").await.1;
    assert_eq!(ids(&v), ["foo:98", "foo:96", "foo:94", "foo:92", "foo:90"]);
    let v = t.get("/p/_partition/foo/_all_docs?limit=5").await.1;
    assert_eq!(ids(&v), ["foo:10", "foo:100", "foo:12", "foo:14", "foo:16"]);
    let v = t.get("/p/_partition/foo/_all_docs?skip=5&limit=5").await.1;
    assert_eq!(ids(&v), ["foo:18", "foo:2", "foo:20", "foo:22", "foo:24"]);
    let v = t.get("/p/_partition/foo/_all_docs?key=%22foo:22%22").await.1;
    assert_eq!(ids(&v), ["foo:22"]);
    // the query limit of partition queries
    t.put(
        "/_node/_local/_config/query_server_config/partition_query_limit",
        json!("2000"),
    )
    .await;
    assert_eq!(ids(&t.get("/p/_partition/foo/_all_docs").await.1).len(), 50);
    let (s, v) = t.get("/p/_partition/foo/_all_docs?limit=2001").await;
    assert_eq!(s, 400);
    assert!(v["reason"].as_str().unwrap().contains("Limit is too large"));
    assert_eq!(
        ids(&t.get("/p/_partition/foo/_all_docs?limit=2000&skip=25").await.1).len(),
        25
    );
    // the partition in the query string must agree with the path
    assert_eq!(t.get("/p/_partition/foo/_all_docs?partition=bar").await.0, 400);
}

#[tokio::test]
async fn a_partition_is_in_one_shard() {
    let t = T::new();
    t.with_docs("s", 4).await;
    let shard = |id: &'static str| {
        let t = &t;
        async move { t.get(&format!("/s/_shards/{id}")).await.1["range"].clone() }
    };
    let foo = shard("foo:2").await;
    assert!(foo.is_string(), "{foo}");
    for id in ["foo:4", "foo:98", "foo:100"] {
        assert_eq!(shard(id).await, foo);
    }
    let v = t.get("/s/_partition/foo/_all_docs?limit=5").await.1;
    assert_eq!(ids(&v), ["foo:10", "foo:100", "foo:12", "foo:14", "foo:16"]);
    assert_eq!(t.get("/s/_partition/foo").await.1["doc_count"], 50);
    assert_eq!(t.get("/s").await.1["doc_count"], 100);
}
