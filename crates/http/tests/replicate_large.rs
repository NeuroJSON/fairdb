//! Replication of documents with large attachments: sent in pieces, as they are stored.

use axum::body::{Body, Bytes};
use axum::http::Request;
use fairdb_http::{router, Config, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const MB: usize = 1 << 20;

fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn text(n: usize) -> Vec<u8> {
    noise(n, 5).iter().map(|b| b'a' + b % 16).collect()
}

struct T {
    app: axum::Router,
    dir: std::path::PathBuf,
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl T {
    fn new(name: &str) -> T {
        let dir = std::env::temp_dir().join(format!("fairdb-replarge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let couch = Couch::new(Config {
            data_dir: Some(dir.clone()),
            ..Default::default()
        })
        .unwrap();
        T {
            app: router(couch),
            dir,
        }
    }

    async fn send(&self, method: &str, path: &str, ct: &str, gzip: bool, body: Vec<u8>) -> (u16, Bytes) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", ct);
        if gzip {
            req = req.header("accept-encoding", "gzip");
        }
        let len = body.len();
        let resp = self
            .app
            .clone()
            .oneshot(req.header("content-length", len).body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        (status, resp.into_body().collect().await.unwrap().to_bytes())
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let body = if body.is_null() {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let (s, b) = self.send(method, path, "application/json", false, body).await;
        assert!((200..300).contains(&s), "{method} {path}: {s} {b:?}");
        serde_json::from_slice(&b).unwrap()
    }

    /// Adds an attachment to a document; its new revision.
    async fn put(&self, doc: &str, rev: Option<&str>, name: &str, ct: &str, data: &[u8]) -> String {
        let rev = rev.map_or(String::new(), |r| format!("?rev={r}"));
        let path = format!("{doc}/{name}{rev}");
        let (s, b) = self.send("PUT", &path, ct, false, data.to_vec()).await;
        assert_eq!(s, 201, "{b:?}");
        let v: Value = serde_json::from_slice(&b).unwrap();
        v["rev"].as_str().unwrap().to_string()
    }

    async fn replicate(&self, source: &str, target: &str) -> Value {
        let v = self
            .ok("POST", "/_replicate", json!({"source": source, "target": target}))
            .await;
        v["history"][0].clone()
    }
}

/// The documents of two databases are the same, their attachments byte for byte, as stored too.
async fn same(a: (&T, &str), b: (&T, &str)) {
    let all = "_all_docs?include_docs=true&revs=true&att_encoding_info=true";
    let x = a.0.ok("GET", &format!("/{}/{all}", a.1), Value::Null).await;
    let y = b.0.ok("GET", &format!("/{}/{all}", b.1), Value::Null).await;
    assert_eq!(x["rows"], y["rows"]);
    for r in x["rows"].as_array().unwrap() {
        for name in r["doc"]["_attachments"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(n, _)| n)
        {
            for gzip in [false, true] {
                let name = name.replace(' ', "%20");
                let path = |db: &str| format!("/{db}/{}/{name}", r["id"].as_str().unwrap());
                let (s, p) = a.0.send("GET", &path(a.1), "", gzip, Vec::new()).await;
                let (t, q) = b.0.send("GET", &path(b.1), "", gzip, Vec::new()).await;
                assert_eq!((s, t), (200, 200));
                assert!(p == q, "{} {name}", r["id"]);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_attachments_replicate() {
    let (t, far) = (T::new("near"), T::new("far"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = far.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for db in ["src", "copy", "back"] {
        t.ok("PUT", &format!("/{db}"), Value::Null).await;
    }
    far.ok("PUT", "/dst", Value::Null).await;

    // one large, not compressible; one that is stored gzipped; both, with small ones
    let (bin, txt) = (noise(9 * MB + 13, 1), text(10 * MB));
    t.put("/src/bin", None, "a%20b.bin", "application/octet-stream", &bin)
        .await;
    t.put("/src/txt", None, "t.txt", "text/plain", &txt).await;
    let r = t
        .put("/src/both", None, "small.txt", "text/plain", b"hello hello hello")
        .await;
    let r = t.put("/src/both", Some(&r), "big.bin", "x/y", &bin[..6 * MB]).await;
    let both = t
        .put("/src/both", Some(&r), "big.txt", "text/plain", &txt[..7 * MB])
        .await;
    // many that are not large, more together than goes in a request
    for i in 0..12 {
        t.put(&format!("/src/m{i:02}"), None, "m", "x/y", &noise(2 * MB, 100 + i))
            .await;
    }
    t.ok("PUT", "/src/none", json!({"n": 1})).await;

    let far_url = format!("{url}/dst");
    for (source, target) in [("src", "copy"), ("src", &*far_url), (&*far_url, "back")] {
        let h = t.replicate(source, target).await;
        assert_eq!(
            (&h["docs_read"], &h["docs_written"], &h["doc_write_failures"]),
            (&json!(16), &json!(16), &json!(0)),
            "{source} {target}"
        );
    }
    same((&t, "src"), (&t, "copy")).await;
    same((&t, "src"), (&far, "dst")).await;
    same((&t, "src"), (&t, "back")).await;

    // edits: attachments the target has are not sent again, new ones are
    let mut d = t.ok("GET", "/src/bin", Value::Null).await;
    d["edited"] = json!(true);
    t.ok("PUT", "/src/bin", d).await;
    t.put("/src/both", Some(&both), "big.bin", "x/y", &noise(5 * MB, 9))
        .await;
    for target in ["copy", &far_url] {
        // (counted on from the checkpoint, as CouchDB does)
        assert_eq!(t.replicate("src", target).await["docs_written"], 18, "{target}");
    }
    same((&t, "src"), (&t, "copy")).await;
    same((&t, "src"), (&far, "dst")).await;
}

/// A target that lost the revision its attachments came with gets them again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attachments_the_target_lost_are_sent_again() {
    let t = T::new("lost");
    for db in ["src", "copy"] {
        t.ok("PUT", &format!("/{db}"), Value::Null).await;
    }
    let bin = noise(5 * MB, 3);
    t.put("/src/d", None, "f", "x/y", &bin).await;
    let mut d = t.ok("GET", "/src/d", Value::Null).await;
    // the target has the first revision, without the attachment
    let bare = json!({"_id": "d", "_rev": d["_rev"], "other": 1});
    t.ok("POST", "/copy/_bulk_docs", json!({"new_edits": false, "docs": [bare]}))
        .await;
    d["edited"] = json!(true);
    t.ok("PUT", "/src/d", d).await;
    let h = t.replicate("src", "copy").await;
    assert_eq!((&h["docs_written"], &h["doc_write_failures"]), (&json!(1), &json!(0)));
    let (s, got) = t.send("GET", "/copy/d/f", "", false, Vec::new()).await;
    assert_eq!(s, 200);
    assert!(got == bin);
}

/// A target that refuses (here: attachments over its limit) counts as a failed document, and
/// the others come through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_ones_do_not_stop_the_others() {
    let t = T::new("refused");
    for db in ["src", "copy"] {
        t.ok("PUT", &format!("/{db}"), Value::Null).await;
    }
    t.put("/src/big", None, "f", "x/y", &noise(6 * MB, 3)).await;
    t.put("/src/ok", None, "f", "x/y", &noise(MB, 4)).await;
    let limit = "/_node/_local/_config/couchdb/max_attachment_size";
    t.ok("PUT", limit, json!("5000000")).await;
    let h = t.replicate("src", "copy").await;
    assert_eq!((&h["docs_written"], &h["doc_write_failures"]), (&json!(1), &json!(1)));
}
