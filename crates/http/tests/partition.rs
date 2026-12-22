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

#[tokio::test]
async fn views_of_a_partition() {
    let t = T::new();
    t.with_docs("p", 1).await;
    let map1 = "function(doc) { if (doc.some) { emit(doc.value, doc.some); } }";
    let map2 = "function(doc) { if (doc.group) { emit([doc.some, doc.group], 1); } }";
    let ddocs = json!({"docs": [
        {"_id": "_design/map", "views": {"some": {"map": map1}}},
        {"_id": "_design/map_some", "views": {"some": {"map": map2}}},
        {"_id": "_design/partitioned_true", "views": {"some": {"map": map1}}, "options": {"partitioned": true}},
        {"_id": "_design/partitioned_false", "views": {"some": {"map": map1}}, "options": {"partitioned": false}},
        {"_id": "_design/reduce", "views": {"some": {"map": map2, "reduce": "_count"}}},
        {"_id": "_design/include_ddocs", "views": {"some": {"map": map1}}, "options": {"include_design": true}}
    ]});
    assert_eq!(t.post("/p/_bulk_docs", ddocs).await.0, 201);
    let v = |path: &str| format!("/p/_partition/foo/_design/{path}/_view/some");
    for d in ["partitioned_true", "map"] {
        let (s, r) = t.get(&v(d)).await;
        assert_eq!(s, 200, "{r}");
        assert_eq!(partitions(&r), ["foo"]);
        assert_eq!(ids(&r).len(), 50);
        let r = t.get(&format!("/p/_partition/bar/_design/{d}/_view/some")).await.1;
        assert_eq!(partitions(&r), ["bar"]);
    }
    let (s, r) = t.get(&format!("{}?partition=bar", v("map"))).await;
    assert_eq!(s, 400);
    assert!(r["reason"].as_str().unwrap().contains("Conflicting value"));
    assert_eq!(
        t.get(&format!("{}?start_key=%22foo:12%22", v("map"))).await.1["rows"],
        json!([])
    );
    // a partitioned design document answers partition queries only, a global one global ones
    let (s, r) = t.get("/p/_design/map/_view/some").await;
    assert_eq!(s, 400);
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("mandatory for queries to this view."));
    let (s, r) = t.get(&v("partitioned_false")).await;
    assert_eq!(s, 400);
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("is not supported in this design doc"));
    assert_eq!(
        ids(&t.get("/p/_design/partitioned_false/_view/some").await.1).len(),
        100
    );
    // the global view of a partitioned database, with ?partition= too
    let r = t.get("/p/_design/map/_view/some?partition=foo&limit=3").await.1;
    assert_eq!(ids(&r), ["foo:2", "foo:4", "foo:6"]);
    assert_eq!(t.get("/p/_partition/_bar/_design/map/_view/some").await.0, 400);
    assert_eq!(t.get("/p/_partition//_design/map/_view/some").await.0, 400);
    let r = t.get(&format!("{}?start_key=12&end_key=20", v("map"))).await.1;
    assert_eq!(ids(&r), ["foo:12", "foo:14", "foo:16", "foo:18", "foo:20"]);
    let r = t.post(&v("map"), json!({"keys": [2, 4, 6]})).await.1;
    assert_eq!(ids(&r), ["foo:2", "foo:4", "foo:6"]);
    let r = t
        .post("/p/_design/partitioned_false/_view/some", json!({"keys": [2, 4, 6]}))
        .await
        .1;
    assert_eq!(ids(&r), ["foo:2", "foo:4", "foo:6"]);
    let r = t.get(&format!("{}?descending=true&limit=5", v("map"))).await.1;
    assert_eq!(ids(&r), ["foo:100", "foo:98", "foo:96", "foo:94", "foo:92"]);
    let r = t.get(&format!("{}?skip=5&limit=5", v("map"))).await.1;
    assert_eq!(ids(&r), ["foo:12", "foo:14", "foo:16", "foo:18", "foo:20"]);
    assert_eq!(ids(&t.get(&format!("{}?key=22", v("map"))).await.1), ["foo:22"]);
    let r = t
        .get(&format!(
            "{}?startkey=%5B%22field%22,%22one%22%5D&endkey=%5B%22field%22,%22one%22%5D&startkey_docid=foo:12&endkey_docid=foo:30",
            v("map_some")
        ))
        .await
        .1;
    assert_eq!(ids(&r), ["foo:12", "foo:18", "foo:24", "foo:30"]);
    // reduce, grouped
    let red = "/p/_partition/foo/_design/reduce/_view/some";
    let r = t.get(&format!("{red}?reduce=true&group_level=1")).await.1;
    assert_eq!(r["rows"], json!([{"key": ["field"], "value": 50}]));
    let both = json!([{"key": ["field", "one"], "value": 16}, {"key": ["field", "two"], "value": 34}]);
    assert_eq!(t.get(&format!("{red}?reduce=true&group_level=2")).await.1["rows"], both);
    assert_eq!(t.get(&format!("{red}?reduce=true&group=true")).await.1["rows"], both);
    let r = t.get(&format!("{red}?reduce=true")).await.1;
    assert_eq!(r["rows"], json!([{"key": null, "value": 50}]));
    // include_design: the partition's documents only
    let r = t.get(&v("include_ddocs")).await.1;
    assert_eq!(partitions(&r), ["foo"]);
    assert_eq!(ids(&r).len(), 50);
    // the query limit
    t.put(
        "/_node/_local/_config/query_server_config/partition_query_limit",
        json!("2000"),
    )
    .await;
    assert_eq!(ids(&t.get(&v("map")).await.1).len(), 50);
    let (s, r) = t.get(&format!("{}?limit=2001", v("map"))).await;
    assert_eq!(s, 400);
    assert!(r["reason"].as_str().unwrap().contains("Limit is too large"));
    // a design document under _partition without a view
    assert_eq!(t.get("/p/_partition/fakekey/_design/mrtest/_view/some").await.0, 404);
    // updates move rows, purges remove them
    let (_, doc) = t.get("/p/foo:2").await;
    let mut doc = doc;
    doc["value"] = json!(4);
    t.put("/p/foo:2", doc).await;
    assert_eq!(ids(&t.get(&format!("{}?key=4", v("map"))).await.1).len(), 2);
    assert_eq!(ids(&t.get(&format!("{}?key=2", v("map"))).await.1).len(), 0);
    let rev = t.get("/p/foo:4").await.1["_rev"].clone();
    t.post("/p/_purge", json!({"foo:4": [rev]})).await;
    assert_eq!(ids(&t.get(&format!("{}?key=4", v("map"))).await.1), ["foo:2"]);
    // a sharded database's partition view
    t.with_docs("s", 4).await;
    t.put("/s/_design/map", json!({"views": {"some": {"map": map1}}})).await;
    let r = t.get("/s/_partition/foo/_design/map/_view/some?limit=3").await.1;
    assert_eq!(ids(&r), ["foo:2", "foo:4", "foo:6"]);
    let r = t
        .get("/s/_partition/bar/_design/map/_view/some?descending=true&limit=2")
        .await
        .1;
    assert_eq!(ids(&r), ["bar:99", "bar:97"]);
}

#[tokio::test]
async fn mango_in_a_partition() {
    let t = T::new();
    t.with_docs("p", 1).await;
    let find = |path: &'static str, body: Value| {
        let t = &t;
        async move { t.post(path, body).await }
    };
    // no index: _all_docs over the partition's ids
    let (s, r) = find(
        "/p/_partition/foo/_find",
        json!({"selector": {"some": "field"}, "limit": 20}),
    )
    .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(partitions(&r), ["foo"]);
    assert_eq!(ids(&r).len(), 20);
    let r = find(
        "/p/_partition/foo/_find",
        json!({"selector": {"_id": {"$gt": "foo:"}}, "limit": 20}),
    )
    .await
    .1;
    assert_eq!(partitions(&r), ["foo"]);
    let r = find("/p/_find", json!({"selector": {"_id": {"$lt": "foo:"}}, "limit": 20}))
        .await
        .1;
    assert_eq!(partitions(&r), ["bar"]);
    let r = find(
        "/p/_partition/foo/_find",
        json!({"selector": {"_id": {"$gt": 0}}, "limit": 20}),
    )
    .await
    .1;
    assert_eq!(partitions(&r), ["foo"]);
    let r = find(
        "/p/_partition/bar/_find",
        json!({"selector": {"value": {"$gte": 6, "$lt": 16}}}),
    )
    .await
    .1;
    assert_eq!(ids(&r).len(), 5);
    assert_eq!(partitions(&r), ["bar"]);
    // a partitioned index (the database's default), used by partition queries only
    let (s, r) = t.post("/p/_index", json!({"index": {"fields": ["value"]}})).await;
    assert_eq!((s, r["result"].as_str()), (200, Some("created")));
    let (_, list) = t.get("/p/_index").await;
    let made = list["indexes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["def"]["fields"] == json!([{"value": "asc"}]))
        .unwrap()
        .clone();
    assert_eq!(made["partitioned"], true);
    let r = find(
        "/p/_partition/foo/_find",
        json!({"selector": {"value": {"$gte": 6, "$lt": 16}}}),
    )
    .await
    .1;
    assert_eq!(ids(&r), ["foo:6", "foo:8", "foo:10", "foo:12", "foo:14"]);
    let (_, e) = find(
        "/p/_partition/foo/_explain",
        json!({"selector": {"value": {"$gte": 6}}}),
    )
    .await;
    assert_eq!(e["index"]["def"], json!({"fields": [{"value": "asc"}]}));
    assert_eq!(e["mrargs"]["partition"], "foo");
    assert_eq!(e["opts"]["partition"], "foo");
    // a global query does not use it
    let (_, e) = find("/p/_explain", json!({"selector": {"value": {"$gte": 6}}})).await;
    assert_eq!(e["index"]["name"], "_all_docs");
    assert_eq!(e["mrargs"]["partition"], Value::Null);
    assert_eq!(e["opts"]["partition"], "");
    let r = find("/p/_find", json!({"selector": {"value": {"$gte": 6}}, "limit": 200}))
        .await
        .1;
    assert_eq!(ids(&r).len(), 95);
    // a global index, used by global queries only
    let (s, _) = t
        .post(
            "/p/_index",
            json!({"index": {"fields": ["some"]}, "partitioned": false, "ddoc": "global"}),
        )
        .await;
    assert_eq!(s, 200);
    let (_, e) = find("/p/_explain", json!({"selector": {"some": "field"}})).await;
    assert_eq!(e["index"]["def"], json!({"fields": [{"some": "asc"}]}));
    assert_eq!(e["partitioned"], false);
    let (_, e) = find("/p/_partition/foo/_explain", json!({"selector": {"some": "field"}})).await;
    assert_eq!(e["index"]["name"], "_all_docs");
    let r = find(
        "/p/_partition/foo/_find",
        json!({"selector": {"some": "field"}, "limit": 100}),
    )
    .await
    .1;
    assert_eq!(ids(&r).len(), 50);
    assert_eq!(partitions(&r), ["foo"]);
    // a design document's partitioned option cannot change under it
    let (s, r) = t
        .post(
            "/p/_index",
            json!({"index": {"fields": ["group"]}, "partitioned": true, "ddoc": "global"}),
        )
        .await;
    assert_eq!((s, r["error"].as_str()), (400, Some("invalid_partitioned_option")));
    // sorts with no index
    let (s, r) = find(
        "/p/_partition/foo/_find",
        json!({"selector": {"some": "field"}, "sort": ["group"]}),
    )
    .await;
    assert_eq!(s, 400);
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("No partitioned index exists for this sort"));
    let (s, r) = find("/p/_find", json!({"selector": {"some": "field"}, "sort": ["group"]})).await;
    assert_eq!(s, 400);
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("No global index exists for this sort"));
    // bookmarks within a partition
    let body = json!({"selector": {"value": {"$gte": 6, "$lt": 16}}, "limit": 3});
    let (_, a) = find("/p/_partition/foo/_find", body.clone()).await;
    assert_eq!(ids(&a), ["foo:6", "foo:8", "foo:10"]);
    let mut next = body;
    next["bookmark"] = a["bookmark"].clone();
    let (_, b) = find("/p/_partition/foo/_find", next).await;
    assert_eq!(ids(&b), ["foo:12", "foo:14"]);
    // a database that is not partitioned
    t.put("/plain", json!(null)).await;
    let (_, e) = find("/plain/_explain", json!({"selector": {"a": 1}})).await;
    assert_eq!(e["mrargs"]["partition"], Value::Null);
    assert_eq!(
        find("/plain/_find?partition=foo", json!({"selector": {"a": 1}}))
            .await
            .0,
        400
    );
}

#[tokio::test]
async fn search_in_a_partition() {
    let t = T::new();
    t.put("/p?partitioned=true", json!(null)).await;
    let docs: Vec<Value> = (1..=10)
        .map(|i| {
            let p = if i % 2 == 0 { "foo" } else { "bar" };
            json!({"_id": format!("{p}:{i}"), "value": i, "some": "field"})
        })
        .collect();
    t.post("/p/_bulk_docs", json!({ "docs": docs })).await;
    let index = "function(doc) { if (doc.some) { index('some', doc.some); } }";
    let ddoc = |opts: Option<Value>| {
        let mut d = json!({"indexes": {"books": {"analyzer": {"name": "standard"}, "index": index}}});
        if let Some(o) = opts {
            d["options"] = o;
        }
        d
    };
    assert_eq!(t.put("/p/_design/library", ddoc(None)).await.0, 201);
    let url = "/p/_partition/foo/_design/library/_search/books";
    let (s, r) = t.get(&format!("{url}?q=some:field")).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(ids(&r), ["foo:10", "foo:2", "foo:4", "foo:6", "foo:8"]);
    let r = t
        .get("/p/_partition/bar/_design/library/_search/books?q=some:field")
        .await
        .1;
    assert_eq!(ids(&r), ["bar:1", "bar:3", "bar:5", "bar:7", "bar:9"]);
    // bookmarks and limits
    let r = t.get(&format!("{url}?q=some:field&limit=3")).await.1;
    assert_eq!(ids(&r), ["foo:10", "foo:2", "foo:4"]);
    let b = r["bookmark"].as_str().unwrap().to_string();
    let r = t.get(&format!("{url}?q=some:field&limit=3&bookmark={b}")).await.1;
    assert_eq!(ids(&r), ["foo:6", "foo:8"]);
    assert_eq!(
        t.get(&format!("{url}?q=some:field&limit=2000&bookmark={b}")).await.0,
        200
    );
    assert_eq!(t.get(&format!("{url}?q=some:field&limit=2001")).await.0, 400);
    assert_eq!(t.post(url, json!({"q": "some:field", "limit": 1})).await.0, 200);
    // global queries of a partitioned index, and conflicting partitions
    let (s, r) = t.get("/p/_design/library/_search/books?q=some:field").await;
    assert_eq!(s, 400);
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("mandatory for queries to this index."));
    assert_eq!(t.post(url, json!({"q": "some:field", "partition": "bar"})).await.0, 400);
    for (k, v) in [
        ("counts", "%5B%22type%22%5D"),
        ("group_field", "some"),
        ("drilldown", "%5B%22key%22,%22a%22%5D"),
    ] {
        let (s, r) = t.get(&format!("{url}?q=some:field&{k}={v}")).await;
        assert_eq!(s, 400, "{k}");
        assert!(r["reason"].as_str().unwrap().contains("are incompatible"), "{r}");
    }
    // a global search design document in a partitioned database
    let rev = t.get("/p/_design/library").await.1["_rev"].clone();
    let mut g = ddoc(Some(json!({"partitioned": false})));
    g["_rev"] = rev;
    assert_eq!(t.put("/p/_design/library", g).await.0, 201);
    let (s, r) = t.get(&format!("{url}?q=some:field")).await;
    assert_eq!(
        (s, r["reason"].as_str()),
        (400, Some("`partition` not supported on this index"))
    );
    assert_eq!(
        ids(&t.get("/p/_design/library/_search/books?q=some:field").await.1).len(),
        10
    );
}

#[tokio::test]
async fn folders_in_partitions() {
    let t = T::new();
    t.put("/p?partitioned=true", json!(null)).await;
    for id in [
        "ds1:sub-01/anat/T1w",
        "ds1:sub-01/func/bold",
        "ds1:sub-02/anat/T1w",
        "ds2:sub-01/anat/T1w",
    ] {
        assert_eq!(
            t.put(&format!("/p/{}", id.replace('/', "%2F")), json!({"m": 1}))
                .await
                .0,
            201
        );
    }
    // the partitions, as folders of the delimiter `:`
    let (_, r) = t.get("/p/_tree/?delimiter=:").await;
    let names: Vec<&str> = r["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["ds1", "ds2"]);
    // a partition's tree
    let (s, r) = t.get("/p/_partition/ds1/_tree/").await;
    assert_eq!(s, 200, "{r}");
    let names: Vec<&str> = r["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["sub-01", "sub-02"]);
    assert_eq!(r["folders"][0]["docs"], 2);
    let (_, r) = t.get("/p/_partition/ds1/_tree/sub-01/").await;
    let names: Vec<&str> = r["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["anat", "func"]);
    // a document by path within its partition
    let (s, d) = t.get("/p/_partition/ds1/_tree/sub-02/anat/T1w").await;
    assert_eq!((s, d["_id"].as_str()), (200, Some("ds1:sub-02/anat/T1w")));
    assert_eq!(
        t.put("/p/_partition/ds2/_tree/sub-02/anat/T1w", json!({"m": 2}))
            .await
            .0,
        201
    );
    assert_eq!(t.get("/p/ds2:sub-02%2Fanat%2FT1w").await.0, 200);
    // a move stays in the partition
    let (s, r) = t
        .post("/p/_partition/ds1/_tree/sub-02/", json!({"move_to": "archive/sub-02"}))
        .await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(t.get("/p/ds1:archive%2Fsub-02%2Fanat%2FT1w").await.0, 200);
    assert_eq!(t.get("/p/ds1:sub-02%2Fanat%2FT1w").await.0, 404);
    // a move out of a partitioned id form is refused per document
    let (_, r) = t.post("/p/_tree/ds2:sub-01/", json!({"move_to": "nopartition"})).await;
    assert!(r["errors"].as_array().is_some_and(|e| !e.is_empty()), "{r}");
    assert_eq!(t.get("/p/ds2:sub-01%2Fanat%2FT1w").await.0, 200);
    // a whole partition's documents deleted at once
    let (s, _) = t.call("DELETE", "/p/_partition/ds2/_tree/?recursive=true", None).await;
    assert_eq!(s, 200);
    assert_eq!(t.get("/p/_partition/ds2").await.1["doc_count"], 0);
    assert_eq!(t.get("/p/_partition/ds1").await.1["doc_count"], 3);
}
