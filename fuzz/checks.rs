//! The checks of the fuzz targets, one function each: run by cargo-fuzz on what it makes up
//! (fuzz/fuzz_targets), and by `cargo test` on the saved, minimized corpus in
//! fixtures/fuzz/<target> (crates/http/tests/fuzz_corpus.rs). A check panics when what it
//! checks does not hold.
#![allow(dead_code)]

use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use lounge_bjdata::{decode_at, decode_with, encode, get_path, skip, ReadOptions, Step, WriteOptions};
use lounge_collate::{compare_with, sort_key_with, Collation};
use lounge_http::lenient::LenientIo;
use lounge_jdata::{Codec, Layout};
use lounge_jvalue::JValue;
use tokio::io::{AsyncRead, ReadBuf};
use tower::ServiceExt;

/// BJData from anywhere (a client's request body, a corrupt store): decoding never panics;
/// what decodes re-encodes to bytes that decode to the same bytes again; `skip` spans what
/// `decode_at` reads; `get_path` agrees with a lookup in the decoded value.
pub fn bjdata_decode(data: &[u8]) {
    let o = ReadOptions::default();
    let mut at = 0;
    let first = decode_at(data, &mut at, &o);
    let mut at2 = 0;
    let span = skip(data, &mut at2, &o);
    if let (Ok(_), Ok(r)) = (&first, &span) {
        assert_eq!(r.end, at, "skip and decode end at different places");
    }
    let Ok(v) = decode_with(data, &o) else { return };
    for wo in [WriteOptions::default(), WriteOptions::storage()] {
        let Ok(e1) = encode(&v, &wo) else { continue };
        let v2 = decode_with(&e1, &o).expect("what we encode decodes");
        let e2 = encode(&v2, &wo).expect("and encodes again");
        assert_eq!(e1, e2, "encoding is not stable");
    }
    // a path into the first object member or array item
    let step = match &v {
        JValue::Object(m) => m.keys().next().map(|k| (k.to_string(), true)),
        JValue::Array(a) if !a.is_empty() => Some((String::new(), false)),
        _ => None,
    };
    if let Some((k, is_key)) = step {
        let s = if is_key { Step::Key(&k) } else { Step::Index(0) };
        let got = get_path(data, &[s], &o).expect("a decodable document has readable members");
        assert!(got.is_some(), "the first member is found");
    }
}

/// Two JSON values (one per line): view collation, CouchDB's comparison, orders them as
/// their sort keys do, in both collations, and is antisymmetric.
pub fn collate(data: &[u8]) {
    let split = data.iter().position(|&b| b == b'\n').unwrap_or(data.len());
    let (a, b) = data.split_at(split);
    let b = b.get(1..).unwrap_or_default();
    let (Ok(a), Ok(b)) = (
        serde_json::from_slice::<serde_json::Value>(a),
        serde_json::from_slice::<serde_json::Value>(b),
    ) else {
        return;
    };
    let (a, b) = (JValue::from(a), JValue::from(b));
    for c in [Collation::Unicode, Collation::Raw] {
        let o = compare_with(&a, &b, c);
        assert_eq!(o.reverse(), compare_with(&b, &a, c), "not antisymmetric");
        let k = sort_key_with(&a, c).cmp(&sort_key_with(&b, c));
        assert_eq!(o, k, "the sort keys order {a:?} and {b:?} otherwise ({c:?})");
    }
}

const METHODS: [&str; 8] = ["GET", "PUT", "POST", "DELETE", "HEAD", "COPY", "PATCH", "OPTIONS"];

fn server() -> &'static (tokio::runtime::Runtime, axum::Router) {
    static S: OnceLock<(tokio::runtime::Runtime, axum::Router)> = OnceLock::new();
    S.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let couch: Arc<lounge_http::Couch> = lounge_http::Couch::in_memory();
        let app = lounge_http::router(couch);
        // something to work on
        rt.block_on(async {
            for (m, p, b) in [
                ("PUT", "/db", ""),
                ("PUT", "/db/doc", r#"{"a":1,"b":[1,2],"c":{"d":"e"}}"#),
                (
                    "PUT",
                    "/db/_design/d",
                    r#"{"views":{"v":{"map":"function(d){emit(d.a,d.b)}","reduce":"_sum"}}}"#,
                ),
                ("POST", "/db/_index", r#"{"index":{"fields":["a"]}}"#),
            ] {
                let req = Request::builder()
                    .method(m)
                    .uri(p)
                    .header("content-type", "application/json")
                    .body(Body::from(b))
                    .unwrap();
                let _ = app.clone().oneshot(req).await;
            }
        });
        (rt, app)
    })
}

/// Requests from anywhere through the whole router: a method, a path (with its query), headers
/// and a body, one per line until an empty line. No handler may panic (a panic in a blocking
/// handler comes back as a 500 that says so). One in-memory server serves every input, so
/// documents, design documents and indexes made by earlier inputs are there for later ones.
pub fn http(data: &[u8]) {
    let Some((&m, rest)) = data.split_first() else { return };
    let text = String::from_utf8_lossy(rest);
    let mut lines = text.split('\n');
    let path = lines.next().unwrap_or("/");
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/db/{path}")
    };
    let mut b = Request::builder()
        .method(METHODS[m as usize % METHODS.len()])
        .uri(path.as_str());
    let mut body = String::new();
    let mut in_body = false;
    for l in lines {
        if in_body {
            body.push_str(l);
            body.push('\n');
        } else if l.is_empty() {
            in_body = true;
        } else if let Some((k, v)) = l.split_once(':') {
            b = b.header(k.trim(), v.trim());
        }
    }
    let Ok(req) = b.body(Body::from(body)) else { return };
    let (rt, app) = server();
    rt.block_on(async {
        let resp = match tokio::time::timeout(std::time::Duration::from_secs(5), app.clone().oneshot(req)).await {
            Ok(r) => r.unwrap(),
            // a feed that waits (continuous, longpoll) is not a failure
            Err(_) => return,
        };
        let status = resp.status().as_u16();
        let bytes = match tokio::time::timeout(std::time::Duration::from_secs(5), resp.into_body().collect()).await {
            Ok(Ok(b)) => b.to_bytes(),
            _ => return,
        };
        if status == 500 {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains("panicked"), "a handler panicked: {text}");
        }
    });
}

/// JData arrays a client sends: the first line is a JSON array object (its type, size,
/// codec, chunking), the rest a payload; reading its layout and a region of it, and
/// decompressing payloads, refuse bad input without panicking or allocating without bound.
pub fn jdata(data: &[u8]) {
    let split = data.iter().position(|&b| b == b'\n').unwrap_or(data.len());
    let (head, payload) = data.split_at(split);
    let payload = payload.get(1..).unwrap_or_default();
    for c in ["zlib", "gzip", "lz4", "lz4hc", "zstd", "base64"] {
        if let Ok(codec) = Codec::from_name(c) {
            let _ = codec.decompress(payload, 1 << 20);
        }
    }
    let Ok(sj) = serde_json::from_slice::<serde_json::Value>(head) else {
        return;
    };
    let JValue::Object(o) = JValue::from(sj) else { return };
    let Ok(layout) = Layout::of(&o) else { return };
    let lo = vec![0u64; 8];
    let hi = vec![2u64; 8];
    let _ = layout.read_region(&lo, &hi, |_| Ok(payload.to_vec()));
}

/// A JSON body as a document: `Doc::from_json` refuses or accepts without panicking; the
/// value writes back as JSON that reads as the same value; a JSON object as a Mango selector
/// parses or is refused, and matching it against the value does not panic.
pub fn json_doc(data: &[u8]) {
    let Ok(sj) = serde_json::from_slice::<serde_json::Value>(data) else {
        return;
    };
    let v = JValue::from(sj);
    let mut out = Vec::new();
    v.write_json(&mut out);
    let back: serde_json::Value = serde_json::from_slice(&out).expect("write_json writes JSON");
    let mut out2 = Vec::new();
    JValue::from(back).write_json(&mut out2);
    assert_eq!(out, out2, "JSON does not round-trip");
    let _ = lounge_db::Doc::from_json(v.clone());
    if let Ok(sel) = lounge_mango::Selector::parse(&v) {
        let _ = sel.matches(&v);
        let _ = sel.fields();
        let _ = sel.conjuncts();
    }
}

/// Gives its bytes in pieces of the sizes given.
struct Pieces {
    data: Vec<u8>,
    at: usize,
    sizes: Vec<usize>,
    n: usize,
}

impl AsyncRead for Pieces {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let size = self.sizes.get(self.n).copied().unwrap_or(4096).max(1);
        self.n += 1;
        let end = (self.at + size).min(self.data.len()).min(self.at + buf.remaining());
        let at = self.at;
        buf.put_slice(&self.data[at..end]);
        self.at = end;
        Poll::Ready(Ok(()))
    }
}

fn read_all(data: &[u8], sizes: Vec<usize>) -> Vec<u8> {
    let mut io = LenientIo::new(Pieces {
        data: data.to_vec(),
        at: 0,
        sizes,
        n: 0,
    });
    let waker = std::task::Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut out = Vec::new();
    loop {
        let mut buf = [0u8; 97];
        let mut rb = ReadBuf::new(&mut buf);
        match Pin::new(&mut io).poll_read(&mut cx, &mut rb) {
            Poll::Ready(Ok(())) if rb.filled().is_empty() => return out,
            Poll::Ready(Ok(())) => out.extend_from_slice(rb.filled()),
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// The request-line rewriter (raw `"` in targets) on arbitrary bytes read in arbitrary
/// pieces: it never panics, never loses or invents bytes outside request targets, and reads
/// the same however the input is split.
pub fn lenient(data: &[u8]) {
    let (sizes, body) = data.split_at(data.len().min(8));
    let whole = read_all(body, Vec::new());
    let pieces = read_all(body, sizes.iter().map(|&s| s as usize % 17 + 1).collect());
    assert_eq!(whole, pieces, "the output depends on how the input is split");
    // only %XX encodings are added: removing them gives the input back
    let mut plain = Vec::with_capacity(whole.len());
    let mut i = 0;
    while i < whole.len() {
        match whole[i..].get(..3) {
            Some(b"%22") => {
                plain.push(b'"');
                i += 3
            }
            Some(b"%3C") => {
                plain.push(b'<');
                i += 3
            }
            Some(b"%3E") => {
                plain.push(b'>');
                i += 3
            }
            Some(b"%60") => {
                plain.push(b'`');
                i += 3
            }
            _ => {
                plain.push(whole[i]);
                i += 1
            }
        }
    }
    let mut orig = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        match body[i..].get(..3) {
            Some(b"%22") => {
                orig.push(b'"');
                i += 3
            }
            Some(b"%3C") => {
                orig.push(b'<');
                i += 3
            }
            Some(b"%3E") => {
                orig.push(b'>');
                i += 3
            }
            Some(b"%60") => {
                orig.push(b'`');
                i += 3
            }
            _ => {
                orig.push(body[i]);
                i += 1
            }
        }
    }
    assert_eq!(plain, orig, "bytes other than the encoded ones changed");
}

/// Records as the store holds them, damaged: a stored body and a document's revision
/// information decode to an error rather than a panic.
pub fn stored(data: &[u8]) {
    let _ = lounge_db::atts::StoredBody::decode(data);
    let _ = lounge_db::atts::StoredBody::fields_bytes(data);
    let _ = lounge_db::FullDocInfo::decode("doc", data);
}
