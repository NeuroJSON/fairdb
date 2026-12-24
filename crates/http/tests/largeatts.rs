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
            // several at once
            if n > 3 * MB {
                let asked = format!("bytes=0-9, {}-{},-7", MB - 3, 2 * MB + 5);
                let r = s.send("GET", &path, &[("range", &asked)], "").await;
                if ct == "text/plain" {
                    assert_eq!(r.status(), 200);
                } else {
                    assert_eq!(r.status(), 206);
                    let b = header(&r, "content-type")
                        .strip_prefix("multipart/byteranges; boundary=\"")
                        .unwrap()
                        .trim_end_matches('"')
                        .to_string();
                    let len = header(&r, "content-length").to_string();
                    let mut want = Vec::new();
                    for (lo, hi) in [(0, 10), (MB - 3, 2 * MB + 6), (n - 7, n)] {
                        let sep = if lo == 0 { "" } else { "\r\n" };
                        let head = format!(
                            "{sep}--{b}\r\nContent-Type: {}\r\nContent-Range: bytes {lo}-{}/{n}\r\n\r\n",
                            ct,
                            hi - 1
                        );
                        want.extend_from_slice(head.as_bytes());
                        want.extend_from_slice(&data[lo..hi]);
                    }
                    want.extend_from_slice(format!("\r\n--{b}--\r\n").as_bytes());
                    assert_eq!(len, want.len().to_string());
                    assert!(bytes(r).await == want);
                    let r = s.send("HEAD", &path, &[("range", &asked)], "").await;
                    assert_eq!((r.status().as_u16(), header(&r, "content-length")), (206, &*len));
                    assert!(bytes(r).await.is_empty());
                    for (r, code) in [("bytes=0-1,9-3", 416), ("bytes=0-1,0-", 200)] {
                        assert_eq!(s.send("GET", &path, &[("range", r)], "").await.status(), code);
                    }
                    let ten = format!("bytes={}", ["0-1"; 10].join(","));
                    assert_eq!(s.send("GET", &path, &[("range", &ten)], "").await.status(), 200);
                }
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

/// A body that comes in pieces, without saying how long it is; `then` after them: nothing
/// (its end), or an error (the client went away).
fn chunked(data: &[u8], cut: bool) -> Body {
    let mut list: Vec<Result<Bytes, std::io::Error>> =
        data.chunks(60_000).map(|c| Ok(Bytes::copy_from_slice(c))).collect();
    if cut {
        list.push(Err(std::io::Error::other("gone")));
    }
    Body::from_stream(futures_util::stream::iter(list))
}

async fn answer(r: Response) -> (u16, Value) {
    let s = r.status().as_u16();
    (s, serde_json::from_slice(&bytes(r).await).unwrap_or(Value::Null))
}

const BIN: &str = "application/octet-stream";

impl Server {
    async fn get(&self, path: &str) -> Value {
        self.json("GET", path, Value::Null).await
    }

    async fn setting(&self, path: &str, v: &str) {
        self.json("PUT", &format!("/_node/_local/_config/{path}"), json!(v))
            .await;
    }
}

/// Uploads stored as they come give what those sent whole do: base64 in the document goes the
/// other way, in memory.
#[tokio::test(flavor = "multi_thread")]
async fn uploads_in_pieces_are_the_same_attachments() {
    use base64::Engine;
    let s = server("upsame");
    for q in [1, 4] {
        let db = format!("/d{q}");
        s.json("PUT", &format!("{db}?q={q}"), Value::Null).await;
        for (i, n) in [0, 5, MB, MB + 1, 4 * MB, 5 * MB + 3].into_iter().enumerate() {
            for (ct, data) in [(BIN, noise(n, 8)), ("text/plain", text(n))] {
                let id = format!("{}{i}", &ct[..4]);
                let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
                let doc = json!({"_attachments": {"f": {"content_type": ct, "data": b64}}});
                s.json("PUT", &format!("{db}/w-{id}"), doc).await;
                // of known length, and not
                for (p, body) in [("k", Body::from(data.clone())), ("c", chunked(&data, false))] {
                    let r = s
                        .send("PUT", &format!("{db}/{p}-{id}/f"), &[("content-type", ct)], body)
                        .await;
                    let (st, v) = answer(r).await;
                    assert_eq!(st, 201, "{v}");
                    let (w, k) = (
                        s.get(&format!("{db}/w-{id}")).await,
                        s.get(&format!("{db}/{p}-{id}")).await,
                    );
                    assert_eq!(w["_attachments"], k["_attachments"], "{p} {id}");
                    assert_eq!(w["_rev"], k["_rev"], "{p} {id}: the same edit, the same revision");
                    let r = s.send("GET", &format!("{db}/{p}-{id}/f"), &[], "").await;
                    assert!(bytes(r).await == data, "{p} {id}");
                }
            }
        }
    }
}

/// A document with its attachments: those stored as they come and those kept in memory, as a
/// client sends them (an edit) and as a replicator does.
#[tokio::test(flavor = "multi_thread")]
async fn a_multipart_document_is_the_same_in_pieces() {
    let s = server("related");
    s.json("PUT", "/d", Value::Null).await;
    let gz = {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(&text(6 * MB)).unwrap();
        e.finish().unwrap()
    };
    // (data with what looks like a boundary in it)
    let mut big = noise(5 * MB, 2);
    big[MB..MB + 9].copy_from_slice(b"\r\n--boun\r");
    let parts: Vec<(&str, &str, &[u8])> = vec![
        ("big", BIN, &big),
        ("small", BIN, b"tiny"),
        ("text", "text/plain", b"hello hello hello"),
        ("gz", "text/plain", &gz),
        ("empty", BIN, b""),
    ];
    let doc = |rev: Option<&str>| {
        let mut atts = json!({});
        for (n, ct, d) in &parts {
            atts[n] = json!({"follows": true, "content_type": ct, "length": d.len(), "revpos": 3});
        }
        atts["gz"]["encoding"] = json!("gzip");
        atts["gz"]["length"] = json!(6 * MB);
        atts["gz"]["encoded_length"] = json!(gz.len());
        atts["gz"]["digest"] = json!("md5-AAAAAAAAAAAAAAAAAAAAAA==");
        atts["big"]["digest"] = json!("md5-BBBBBBBBBBBBBBBBBBBBBA==");
        let mut d = json!({"n": 1, "_attachments": atts});
        if let Some(r) = rev {
            d["_rev"] = json!(r);
        }
        d
    };
    let related = |json: &Value, pad: usize, names: bool| {
        let mut b = format!("--bound\r\nContent-Type: application/json\r\n\r\n{json}").into_bytes();
        for (n, ct, d) in &parts {
            b.extend_from_slice(b"\r\n--bound\r\n");
            if names {
                b.extend_from_slice(format!("Content-Disposition: attachment; filename=\"{n}\"\r\n").as_bytes());
            }
            b.extend_from_slice(format!("Content-Type: {ct}\r\n\r\n").as_bytes());
            b.extend_from_slice(d);
        }
        b.extend_from_slice(b"\r\n--bound--");
        b.extend(std::iter::repeat_n(b' ', pad));
        b
    };
    let ct = [("content-type", "multipart/related; boundary=\"bound\"")];
    let check = |v: &Value, data_of: &str| {
        for (n, ..) in &parts {
            assert_eq!(v["_attachments"][n]["stub"], json!(true), "{data_of} {n}: {v}");
        }
    };
    // an edit
    let body = related(&doc(None), 10, true);
    let r = s.send("PUT", "/d/edit", &ct, chunked(&body, false)).await;
    let (st, v) = answer(r).await;
    assert_eq!(st, 201, "{v}");
    let e = s.get("/d/edit").await;
    check(&e, "edit");
    assert_eq!(e["_attachments"]["big"]["revpos"], json!(1));
    assert_ne!(
        e["_attachments"]["big"]["digest"],
        json!("md5-BBBBBBBBBBBBBBBBBBBBBA==")
    );
    // a replicated revision, its parts in order
    let rev = "3-0123456789abcdef0123456789abcdef";
    let body = related(&doc(Some(rev)), 0, false);
    let r = s.send("PUT", "/d/rep?new_edits=false", &ct, body).await;
    let (st, v) = answer(r).await;
    assert_eq!(st, 201, "{v}");
    let e = s.get("/d/rep").await;
    check(&e, "rep");
    assert_eq!(e["_rev"], json!(rev));
    for (n, d) in [
        ("big", "md5-BBBBBBBBBBBBBBBBBBBBBA=="),
        ("gz", "md5-AAAAAAAAAAAAAAAAAAAAAA=="),
    ] {
        assert_eq!(
            (&e["_attachments"][n]["digest"], &e["_attachments"][n]["revpos"]),
            (&json!(d), &json!(3))
        );
    }
    for id in ["edit", "rep"] {
        for (n, _, d) in &parts {
            let r = s.send("GET", &format!("/d/{id}/{n}"), &[], "").await;
            let want: &[u8] = if *n == "gz" { &text(6 * MB) } else { d };
            assert!(bytes(r).await == want, "{id} {n}");
        }
    }
    // what is not a whole multipart body, and what does not fit its document
    let good = related(&doc(None), 0, true);
    for (what, body) in [
        ("cut", good[..good.len() - 20].to_vec()),
        ("no boundary", noise(2 * MB, 4)),
        ("unknown part", related(&json!({"_attachments": {}}), 0, true)),
        (
            "no JSON",
            [b"--bound\r\n\r\nnope\r\n--bound--".to_vec(), vec![b' '; 2 * MB]].concat(),
        ),
    ] {
        let (st, v) = answer(s.send("PUT", "/d/bad", &ct, chunked(&body, false)).await).await;
        assert_eq!(st, 400, "{what}: {v}");
        assert_eq!(s.send("GET", "/d/bad", &[], "").await.status(), 404);
    }
    // a conflict is told before the attachments come
    let (st, _) = answer(s.send("PUT", "/d/edit", &ct, chunked(&good, true)).await).await;
    assert_eq!(st, 409);
}

/// What is refused, cut off or too large leaves nothing to see, and compaction removes it.
#[tokio::test(flavor = "multi_thread")]
async fn uploads_that_fail_leave_nothing() {
    let s = server("fail");
    s.json("PUT", "/d", Value::Null).await;
    let ddoc = json!({"validate_doc_update": "function(n) { if (n._id == 'no') throw({forbidden: 'no'}); }"});
    s.json("PUT", "/d/_design/v", ddoc).await;
    s.setting("couchdb/max_attachment_size", &(6 * MB).to_string()).await;
    let data = noise(6 * MB, 6);
    let h = [("content-type", BIN)];
    // the client goes away
    let (st, _) = answer(s.send("PUT", "/d/cut/f", &h, chunked(&data, true)).await).await;
    assert_eq!(st, 400);
    // too large: said, not said, and small ones in documents
    let more = noise(6 * MB + 1, 7);
    for body in [Body::from(more.clone()), chunked(&more, false)] {
        let (st, v) = answer(s.send("PUT", "/d/large/f", &h, body).await).await;
        assert_eq!(
            (st, &v["error"], &v["reason"]),
            (413, &json!("attachment_too_large"), &json!("f"))
        );
    }
    // refused by a validation function, once it is there
    let (st, v) = answer(s.send("PUT", "/d/no/f", &h, data.clone()).await).await;
    assert_eq!((st, &v["error"]), (403, &json!("forbidden")));
    // encoded data that is not
    let hz = [("content-type", BIN), ("content-encoding", "gzip")];
    let (st, _) = answer(s.send("PUT", "/d/gz/f", &hz, data.clone()).await).await;
    assert_eq!(st, 400);
    // a conflict, before any of it is read
    s.json("PUT", "/d/there", json!({})).await;
    for path in ["/d/there/f", "/d/there/f?rev=1-0123456789abcdef0123456789abcdef"] {
        let (st, v) = answer(s.send("PUT", path, &h, chunked(&data, true)).await).await;
        assert_eq!((st, &v["error"]), (409, &json!("conflict")));
    }
    let (st, _) = answer(s.send("PUT", "/none/x/f", &h, chunked(&data, true)).await).await;
    assert_eq!(st, 404);
    for id in ["cut", "large", "no", "gz"] {
        assert_eq!(s.send("GET", &format!("/d/{id}"), &[], "").await.status(), 404);
    }
    // the most there may be, and then nothing but it
    let (st, v) = answer(s.send("PUT", "/d/fits/f", &h, chunked(&data, false)).await).await;
    assert_eq!(st, 201, "{v}");
    let mut file = 0;
    for _ in 0..100 {
        s.compact().await;
        file = s.get("/d").await["sizes"]["file"].as_u64().unwrap() as usize;
        if file < 8 * MB {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(file < 8 * MB, "{file}");
    assert!(bytes(s.send("GET", "/d/fits/f", &[], "").await).await == data);
    // the limit is every attachment's; `max_http_request_size`, when set, every request's
    s.setting("couchdb/max_attachment_size", "3").await;
    let small = json!({"_attachments": {"a": {"data": "YWFhYQ=="}}});
    let r = s
        .send(
            "PUT",
            "/d/s",
            &[("content-type", "application/json")],
            small.to_string(),
        )
        .await;
    assert_eq!(answer(r).await.0, 413);
    s.setting("couchdb/max_attachment_size", "infinity").await;
    s.setting("chttpd/max_http_request_size", &(2 * MB).to_string()).await;
    let (st, v) = answer(s.send("PUT", "/d/x/f", &h, data).await).await;
    assert_eq!((st, &v["error"]), (413, &json!("too_large")));
}

/// Many at once, with compactions and other writers, in a budget none of them would fit whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_uploads_at_once_in_little_memory() {
    let s = Arc::new(server("many"));
    s.json("PUT", "/d", Value::Null).await;
    s.setting("chttpd/max_request_memory", &(128 * MB).to_string()).await;
    s.json("PUT", "/_node/_local/_config/admins/adm", json!("pw")).await;
    let auth = ("authorization", "Basic YWRtOnB3");
    let mut tasks = Vec::new();
    // (6 of 12 MB each: 96 MB is the share of clients with credentials)
    for i in 0..6u64 {
        let s = s.clone();
        tasks.push(tokio::spawn(async move {
            let data = noise(20 * MB, i);
            let path = format!("/d/u{i}/f");
            let r = s
                .send("PUT", &path, &[("content-type", BIN), auth], chunked(&data, false))
                .await;
            let (st, v) = answer(r).await;
            assert_eq!(st, 201, "{v}");
            assert!(bytes(s.send("GET", &path, &[auth], "").await).await == data);
        }));
    }
    let s2 = s.clone();
    let churn = tokio::spawn(async move {
        for i in 0..60 {
            let j = ("content-type", "application/json");
            let r = s2.send("PUT", &format!("/d/s{i}"), &[auth, j], "{}").await;
            assert_eq!(r.status(), 201);
            if i % 5 == 0 {
                s2.send("POST", "/d/_compact", &[auth, j], "{}").await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    });
    for t in tasks {
        t.await.unwrap();
    }
    churn.await.unwrap();
    for i in 0..6u64 {
        let r = s.send("GET", &format!("/d/u{i}/f"), &[auth], "").await;
        assert!(bytes(r).await == noise(20 * MB, i));
    }
}
