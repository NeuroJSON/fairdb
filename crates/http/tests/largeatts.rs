//! Large attachments: sent to clients in pieces, whatever else happens to the document
//! meanwhile.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::Request;
use axum::response::Response;
use fairdb_http::{router, Config, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    app: axum::Router,
    couch: Arc<Couch>,
    _dir: Dir,
}

fn server(name: &str) -> Server {
    let dir = Dir(std::env::temp_dir().join(format!("fairdb-largeatts-{}-{name}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let couch = Couch::new(Config {
        data_dir: Some(dir.0.clone()),
        ..Default::default()
    })
    .unwrap();
    Server {
        app: router(couch.clone()),
        couch,
        _dir: dir,
    }
}

impl Server {
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
        let mut b = Request::builder().method(method).uri(path);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        self.app.clone().oneshot(b.body(body.into()).unwrap()).await.unwrap()
    }

    async fn json(&self, method: &str, path: &str, body: Value) -> Value {
        let r = self
            .send(
                method,
                path,
                &[("content-type", "application/json")],
                if body.is_null() {
                    String::new()
                } else {
                    body.to_string()
                },
            )
            .await;
        let s = r.status();
        let b = bytes(r).await;
        assert!(s.is_success(), "{method} {path}: {s} {}", String::from_utf8_lossy(&b));
        serde_json::from_slice(&b).unwrap()
    }

    /// Puts an attachment; the new revision.
    async fn put(&self, path: &str, ct: &str, data: &[u8]) -> String {
        let r = self.send("PUT", path, &[("content-type", ct)], data.to_vec()).await;
        assert_eq!(r.status(), 201);
        let v: Value = serde_json::from_slice(&bytes(r).await).unwrap();
        v["rev"].as_str().unwrap().to_string()
    }

    async fn compact(&self) {
        self.json("POST", "/d/_compact", json!({})).await;
        for _ in 0..1000 {
            if self.json("GET", "/d", Value::Null).await["compact_running"] == json!(false) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("compaction does not end");
    }
}

async fn bytes(r: Response) -> Bytes {
    r.into_body().collect().await.unwrap().to_bytes()
}

fn header<'a>(r: &'a Response, k: &str) -> &'a str {
    r.headers().get(k).map_or("", |v| v.to_str().unwrap())
}

fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Text that compresses, but not to nothing.
fn text(n: usize) -> Vec<u8> {
    noise(n, 5).iter().map(|b| b'a' + b % 16).collect()
}

const MB: usize = 1 << 20;

#[tokio::test(flavor = "multi_thread")]
async fn downloads_in_pieces_are_the_same_bytes() {
    let s = server("same");
    s.json("PUT", "/d", Value::Null).await;
    let sizes = [0, 1, MB - 1, MB, MB + 1, 5 * MB + 77];
    for (i, n) in sizes.into_iter().enumerate() {
        for (ct, data) in [("application/octet-stream", noise(n, 3)), ("text/plain", text(n))] {
            let path = format!("/d/{}{i}/f", &ct[..4]);
            s.put(&path, ct, &data).await;
            let r = s.send("GET", &path, &[], "").await;
            assert_eq!(
                (r.status().as_u16(), header(&r, "content-length")),
                (200, &*n.to_string())
            );
            assert!(bytes(r).await == data, "{path}");
            // a HEAD: the same headers, no data
            let r = s.send("HEAD", &path, &[], "").await;
            assert_eq!(
                (r.status().as_u16(), header(&r, "content-length")),
                (200, &*n.to_string())
            );
            assert!(bytes(r).await.is_empty());
            // as stored
            let r = s.send("GET", &path, &[("accept-encoding", "gzip")], "").await;
            if ct == "text/plain" {
                assert_eq!(header(&r, "content-encoding"), "gzip");
                let len: usize = header(&r, "content-length").parse().unwrap();
                let z = bytes(r).await;
                assert_eq!(z.len(), len);
                let mut out = Vec::new();
                std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&z[..]), &mut out).unwrap();
                assert!(out == data, "{path} encoded");
            } else {
                assert_eq!(header(&r, "content-encoding"), "");
                assert!(bytes(r).await == data);
            }
            for (lo, hi) in [
                (0, 0),
                (MB - 1, MB),
                (MB, 3 * MB + 5),
                (10, 5 * MB),
                (3 * MB, 5 * MB + 76),
            ] {
                if hi >= n {
                    continue;
                }
                let r = s
                    .send("GET", &path, &[("range", &format!("bytes={lo}-{hi}"))], "")
                    .await;
                assert_eq!(r.status(), 206);
                assert_eq!(header(&r, "content-range"), format!("bytes {lo}-{hi}/{n}"));
                assert_eq!(header(&r, "content-length"), (hi - lo + 1).to_string());
                assert!(bytes(r).await == data[lo..=hi], "{path} {lo}-{hi}");
            }
            let r = s.send("GET", &path, &[("range", &format!("bytes={n}-"))], "").await;
            assert_eq!(r.status().as_u16(), if n == 0 { 200 } else { 416 });
        }
    }
}

/// A download goes on over the replacement of its revision and a compaction; once it ends (or
/// is given up), the next compaction removes the data.
#[tokio::test(flavor = "multi_thread")]
async fn compaction_leaves_what_is_being_read() {
    let s = server("compact");
    s.json("PUT", "/d", Value::Null).await;
    let (bin, txt) = (noise(6 * MB, 1), text(12 * MB));
    let r1 = s.put("/d/bin/f", "application/octet-stream", &bin).await;
    let r2 = s.put("/d/txt/f", "text/plain", &txt).await;
    let mut a = s.send("GET", "/d/bin/f", &[], "").await.into_body();
    let mut b = s.send("GET", "/d/txt/f", &[], "").await.into_body();
    let given_up = s.send("GET", "/d/bin/f", &[], "").await;
    let mut got = a.frame().await.unwrap().unwrap().into_data().unwrap().to_vec();
    let mut got_txt = b.frame().await.unwrap().unwrap().into_data().unwrap().to_vec();
    assert!(got.len() < bin.len() && got_txt.len() < txt.len());
    // (deleted: nothing else has the data)
    s.json("DELETE", &format!("/d/bin?rev={r1}"), Value::Null).await;
    s.put(&format!("/d/txt/f?rev={r2}"), "text/plain", b"short").await;
    s.compact().await;
    let file = |v: &Value| v["sizes"]["file"].as_u64().unwrap() as usize;
    let kept = file(&s.json("GET", "/d", Value::Null).await);
    assert!(kept > 6 * MB, "{kept}");
    got.extend(a.collect().await.unwrap().to_bytes());
    got_txt.extend(b.collect().await.unwrap().to_bytes());
    assert!(got == bin && got_txt == txt);
    drop(given_up);
    s.compact().await;
    let left = file(&s.json("GET", "/d", Value::Null).await);
    assert!(left < 2 * MB, "{left}");
    // the database is closed once the downloads are over, not before
    s.couch.close_unused_for(std::time::Duration::ZERO);
    assert_eq!(s.couch.open_count(), 0);
}
