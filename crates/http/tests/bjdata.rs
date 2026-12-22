//! BJData requests and responses (`application/bjdata`), with JData payloads as byte arrays
//! in BJData and base64 in JSON, checked against jdaiconv's own JSON and BJData files.

use std::path::Path;

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Couch};
use fairdb_jvalue::{DType, JValue};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const BJ: &str = "application/bjdata";

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (u16, String, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status().as_u16();
    let ct = resp
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    (
        status,
        ct,
        resp.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/jdata")
            .join(name),
    )
    .unwrap()
}

/// Equal as text, member order included.
fn same(a: &Value, b: &Value) {
    assert_eq!(serde_json::to_string(a).unwrap(), serde_json::to_string(b).unwrap());
}

fn without_rev(mut v: Value) -> Value {
    v.as_object_mut().unwrap().shift_remove("_rev");
    v
}

async fn setup() -> axum::Router {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", &[], Vec::new()).await;
    app
}

#[tokio::test]
async fn jdai_bjdata_reads_back_as_jdai_json() {
    let app = setup().await;
    // jdaiconv wrote the same document twice, in BJData and in JSON
    let (s, _, b) = call(
        &app,
        "PUT",
        "/db/vol",
        &[("content-type", BJ)],
        fixture("vol_zlib_chunks.bjd"),
    )
    .await;
    assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    let (_, ct, b) = call(&app, "GET", "/db/vol", &[], Vec::new()).await;
    assert_eq!(ct, "application/json");
    let want: Value = serde_json::from_slice(&fixture("vol_zlib_chunks.json")).unwrap();
    same(&without_rev(serde_json::from_slice(&b).unwrap()), &want);

    // the JSON one reads back the same
    let app2 = setup().await;
    call(
        &app2,
        "PUT",
        "/db/vol",
        &[("content-type", "application/json")],
        fixture("vol_zlib_chunks.json"),
    )
    .await;
    let (_, _, b2) = call(&app2, "GET", "/db/vol", &[], Vec::new()).await;
    same(&without_rev(serde_json::from_slice(&b2).unwrap()), &want);

    // read as BJData: the payloads are byte arrays again, as jdai wrote them
    let (s, ct, b) = call(&app2, "GET", "/db/vol", &[("accept", BJ)], Vec::new()).await;
    assert_eq!((s, ct.as_str()), (200, BJ));
    let v = fairdb_bjdata::decode(&b).unwrap();
    let zip = v.get("vol").unwrap().get("_ArrayZipData_").unwrap().as_array().unwrap();
    assert_eq!(zip.len(), 8);
    let JValue::NdArray(a) = &zip[0] else {
        panic!("a byte array, not {:?}", zip[0])
    };
    assert_eq!(a.dtype, DType::UInt8);
    // the one uploaded as BJData reads back as jdai wrote it, typed annotations and all
    let (_, _, b) = call(&app, "GET", "/db/vol", &[("accept", BJ)], Vec::new()).await;
    let jdai = fairdb_bjdata::decode(&fixture("vol_zlib_chunks.bjd")).unwrap();
    assert_eq!(
        fairdb_bjdata::decode(&b).unwrap().get("vol"),
        jdai.get("vol"),
        "the array object as jdai wrote it"
    );
}

#[tokio::test]
async fn bjdata_documents_and_listings() {
    let app = setup().await;
    // a BJData document with typed values: they read back as JSON lists, and as BJData unchanged
    let doc: JValue = serde_json::from_value::<serde_json::Value>(json!({"n": 1, "s": "x"}))
        .unwrap()
        .into();
    let mut o = doc.as_object().unwrap().clone();
    o.insert(
        "m".into(),
        JValue::NdArray(Box::new(fairdb_jvalue::NdArray {
            dtype: DType::Int16,
            dims: vec![2, 2],
            order: fairdb_jvalue::Order::RowMajor,
            complex: false,
            data: [1i16, 2, 3, 4].iter().flat_map(|x| x.to_le_bytes()).collect(),
        })),
    );
    let bytes = fairdb_bjdata::encode(&JValue::Object(o.clone()), &fairdb_bjdata::WriteOptions::storage()).unwrap();
    assert_eq!(call(&app, "PUT", "/db/t", &[("content-type", BJ)], bytes).await.0, 201);
    // in JSON, as a JData annotation (as jdai writes it)
    let (_, _, b) = call(&app, "GET", "/db/t", &[], Vec::new()).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    same(
        &v["m"],
        &json!({"_ArrayType_":"int16","_ArraySize_":[2,2],"_ArrayData_":[1,2,3,4]}),
    );
    let (_, _, b) = call(&app, "GET", "/db/t", &[("accept", BJ)], Vec::new()).await;
    assert_eq!(fairdb_bjdata::decode(&b).unwrap().get("m"), o.get("m"));

    // _all_docs and _bulk_get answer in BJData when asked
    let (s, ct, b) = call(
        &app,
        "GET",
        "/db/_all_docs?include_docs=true",
        &[("accept", BJ)],
        Vec::new(),
    )
    .await;
    assert_eq!((s, ct.as_str()), (200, BJ));
    let v = fairdb_bjdata::decode(&b).unwrap();
    assert_eq!(v.get("total_rows"), Some(&JValue::Int(1)));
    let body = serde_json::to_vec(&json!({"docs":[{"id":"t"}]})).unwrap();
    let (_, ct, b) = call(
        &app,
        "POST",
        "/db/_bulk_get",
        &[("accept", BJ), ("content-type", "application/json")],
        body,
    )
    .await;
    assert_eq!(ct, BJ);
    assert!(fairdb_bjdata::decode(&b).unwrap().get("results").is_some());
    // _bulk_docs takes BJData bodies too
    let bulk = fairdb_bjdata::encode(
        &serde_json::from_value::<serde_json::Value>(json!({"docs":[{"_id":"b1"},{"_id":"b2"}]}))
            .unwrap()
            .into(),
        &fairdb_bjdata::WriteOptions::storage(),
    )
    .unwrap();
    assert_eq!(
        call(&app, "POST", "/db/_bulk_docs", &[("content-type", BJ)], bulk)
            .await
            .0,
        201
    );
    assert_eq!(call(&app, "GET", "/db/b2", &[], Vec::new()).await.0, 200);
}

#[tokio::test]
async fn bad_bjdata_is_refused() {
    let app = setup().await;
    assert_eq!(
        call(&app, "PUT", "/db/x", &[("content-type", BJ)], b"[[[".to_vec())
            .await
            .0,
        400
    );
    // fairdb's own blob references may not come from clients
    let mut o = fairdb_jvalue::Object::new();
    o.insert(
        "r".into(),
        JValue::Ext {
            kind: fairdb_db::jdata::BLOB_REF,
            bytes: vec![0; 40],
        },
    );
    let bytes = fairdb_bjdata::encode(&JValue::Object(o), &fairdb_bjdata::WriteOptions::storage()).unwrap();
    assert_eq!(call(&app, "PUT", "/db/x", &[("content-type", BJ)], bytes).await.0, 400);
}

/// `_bulk_get` writes JSON from the documents' text; BJData builds the values: the same
/// answer either way.
#[tokio::test]
async fn bulk_get_text_matches_its_values() {
    let app = setup().await;
    let put = |path: &'static str, body: Value| {
        let app = app.clone();
        async move {
            let (_, _, b) = call(
                &app,
                "PUT",
                path,
                &[("content-type", "application/json")],
                body.to_string().into_bytes(),
            )
            .await;
            serde_json::from_slice::<Value>(&b).unwrap()
        }
    };
    let r = put("/db/a", json!({"n": 1, "s": "x\"y", "o": {"l": [1, 2.5, null]}})).await;
    let r1 = r["rev"].as_str().unwrap().to_string();
    put("/db/e", json!({})).await;
    let bulk = json!({"new_edits": false, "docs": [
        {"_id": "c", "_rev": "1-aaaa", "v": 1},
        {"_id": "c", "_rev": "1-bbbb", "v": 2},
        {"_id": "d", "_rev": "2-cccc", "_deleted": true, "_revisions": {"start": 2, "ids": ["cccc", "dddd"]}}
    ]});
    call(
        &app,
        "POST",
        "/db/_bulk_docs",
        &[("content-type", "application/json")],
        bulk.to_string().into_bytes(),
    )
    .await;
    let body = json!({"docs": [
        {"id": "a"}, {"id": "a", "rev": r1}, {"id": "nope"}, {"rev": "1-x"}, {"id": "a", "rev": "bad"},
        {"id": "c", "rev": "1-aaaa"}, {"id": "c", "rev": "1-zzzz"}, {"id": "d", "rev": "2-cccc"}, {"id": "e"}
    ]})
    .to_string()
    .into_bytes();
    for q in ["", "?revs=true", "?revs=true&latest=true", "?attachments=true"] {
        let path = format!("/db/_bulk_get{q}");
        let (s, _, j) = call(
            &app,
            "POST",
            &path,
            &[("content-type", "application/json")],
            body.clone(),
        )
        .await;
        assert_eq!(s, 200);
        let (_, _, b) = call(
            &app,
            "POST",
            &path,
            &[("content-type", "application/json"), ("accept", BJ)],
            body.clone(),
        )
        .await;
        let text = std::str::from_utf8(&j).unwrap().trim_end().to_string();
        assert_eq!(text, fairdb_bjdata::decode(&b).unwrap().to_json_string(), "{q}");
    }
}

/// A plain BJData read is the stored members as they are; it must decode to what the full
/// route (taken with `?rev=`) gives, and step aside for what needs rendering.
#[tokio::test]
async fn stored_bjdata_read_matches_the_full_route() {
    let app = setup().await;
    let big = (0..400).map(|i| (i % 251) as u8).collect::<Vec<u8>>();
    let b64 = |b: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b);
    let docs = [
        json!({"_id": "plain", "name": "Balloon", "n": 16, "x": -2.5, "big": 12345678901234567890u64,
               "nested": {"a": [1, "two", null, true, {"b": []}], "é": "café"}, "empty": {}}),
        // a JData array small enough to stay in the body, and one whose data is stored apart
        json!({"_id": "small_array", "vol": {"_ArrayType_": "uint8", "_ArraySize_": [2, 2],
               "_ArrayZipType_": "zlib", "_ArrayZipSize_": [1, 4], "_ArrayZipData_": b64(&[1, 2, 3, 4])}}),
        json!({"_id": "large_array", "vol": {"_ArrayType_": "uint8", "_ArraySize_": [400],
               "_ArrayData_": big}}),
        json!({"_id": "with_att", "a": 1, "_attachments": {"f.txt": {"content_type": "text/plain", "data": b64(b"hello")}}}),
    ];
    for d in &docs {
        let (s, _, b) = call(
            &app,
            "PUT",
            &format!("/db/{}", d["_id"].as_str().unwrap()),
            &[("content-type", "application/json")],
            d.to_string().into_bytes(),
        )
        .await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    }
    for d in &docs {
        let id = d["_id"].as_str().unwrap();
        let (s, ct, plain) = call(&app, "GET", &format!("/db/{id}"), &[("accept", BJ)], vec![]).await;
        assert_eq!((s, ct.as_str()), (200, BJ), "{id}");
        let v = fairdb_bjdata::decode(&plain).unwrap();
        let rev = match &v {
            JValue::Object(o) => o["_rev"].as_str().unwrap().to_string(),
            _ => panic!("{id}: not an object"),
        };
        let (_, _, full) = call(&app, "GET", &format!("/db/{id}?rev={rev}"), &[("accept", BJ)], vec![]).await;
        assert_eq!(v, fairdb_bjdata::decode(&full).unwrap(), "{id}");
        // the revision is the ETag, and it answers If-None-Match
        let (s, _, _) = call(
            &app,
            "GET",
            &format!("/db/{id}"),
            &[("accept", BJ), ("if-none-match", &format!("\"{rev}\""))],
            vec![],
        )
        .await;
        assert_eq!(s, 304, "{id}");
    }
    // a deleted document is not found either way
    let (_, _, b) = call(&app, "GET", "/db/plain", &[], vec![]).await;
    let rev = serde_json::from_slice::<Value>(&b).unwrap()["_rev"]
        .as_str()
        .unwrap()
        .to_string();
    call(&app, "DELETE", &format!("/db/plain?rev={rev}"), &[], vec![]).await;
    let (s, _, _) = call(&app, "GET", "/db/plain", &[("accept", BJ)], vec![]).await;
    assert_eq!(s, 404);
}

/// A BJData answer of rows: the rows without their documents as JSON values (to compare
/// with the JSON answer), and the documents by id.
fn split_rows(v: &JValue, list: &str) -> (Value, Vec<(String, JValue)>) {
    let mut docs = Vec::new();
    let mut v = v.clone();
    if let JValue::Object(o) = &mut v {
        if let Some(JValue::Array(rows)) = o.get_mut(list) {
            for r in rows {
                if let JValue::Object(r) = r {
                    if let Some(d) = r.shift_remove("doc") {
                        let id = r.get("id").and_then(JValue::as_str).unwrap_or_default().to_string();
                        r.insert("doc".into(), JValue::Str("<doc>".into()));
                        docs.push((id, d));
                    }
                }
            }
        }
    }
    (Value::from(&v), docs)
}

fn json_rows(mut v: Value, list: &str) -> Value {
    for r in v[list].as_array_mut().into_iter().flatten() {
        if let Some(d) = r.get_mut("doc") {
            *d = json!("<doc>");
        }
    }
    v
}

/// Listings, views and change feeds answered in BJData are written as they are sent (with
/// documents from their stored bytes when nothing needs rendering): the same rows as the
/// JSON answers, and each document as the full route reads it.
#[tokio::test]
async fn listings_and_changes_in_bjdata_match_json() {
    let app = setup().await;
    let b64 = |b: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b);
    let mut docs = vec![
        json!({"_id": "big", "text": "x".repeat(1_500_000), "n": 1}),
        json!({"_id": "array_apart", "vol": {"_ArrayType_": "uint8", "_ArraySize_": [400],
               "_ArrayData_": (0..400).map(|i| (i % 251) as u8).collect::<Vec<u8>>()}}),
        json!({"_id": "with_att", "a": 1, "_attachments": {"f.txt": {"content_type": "text/plain", "data": b64(b"hello")}}}),
        json!({"_id": "decimal", "t": 0.0000022, "big": 12345678901234567890u64, "é": "café"}),
        json!({"_id": "_design/d", "views": {"v": {"map": "function (d) { if (d.n !== undefined) emit([d.n, d._id], {n: d.n}); }"},
                                             "r": {"map": "function (d) { if (d.n !== undefined) emit(d.n % 3, d.n); }", "reduce": "_sum"}}}),
    ];
    for i in 0..40 {
        docs.push(json!({"_id": format!("doc{i:02}"), "n": i, "tags": ["a", i]}));
    }
    for d in &docs {
        let (s, _, b) = call(
            &app,
            "PUT",
            &format!("/db/{}", d["_id"].as_str().unwrap()),
            &[("content-type", "application/json")],
            d.to_string().into_bytes(),
        )
        .await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    }
    // a deleted document, and a local one
    let (_, _, b) = call(&app, "GET", "/db/doc39", &[], vec![]).await;
    let rev = serde_json::from_slice::<Value>(&b).unwrap()["_rev"]
        .as_str()
        .unwrap()
        .to_string();
    call(&app, "DELETE", &format!("/db/doc39?rev={rev}"), &[], vec![]).await;
    call(&app, "PUT", "/db/_local/l", &[], br#"{"x":1}"#.to_vec()).await;

    let full = |id: String| {
        let app = app.clone();
        async move {
            let (_, _, b) = call(&app, "GET", &format!("/db/{}", urlencode(&id)), &[], vec![]).await;
            let rev = serde_json::from_slice::<Value>(&b).unwrap()["_rev"]
                .as_str()
                .unwrap()
                .to_string();
            let (_, _, b) = call(
                &app,
                "GET",
                &format!("/db/{}?rev={rev}", urlencode(&id)),
                &[("accept", BJ)],
                vec![],
            )
            .await;
            fairdb_bjdata::decode(&b).unwrap()
        }
    };
    let keys = r#"["doc01","nope","doc39","big","with_att"]"#;
    let paths = [
        ("/db/_all_docs".to_string(), "rows"),
        ("/db/_all_docs?include_docs=true".to_string(), "rows"),
        (
            "/db/_all_docs?include_docs=true&descending=true&skip=3&limit=20&update_seq=true".to_string(),
            "rows",
        ),
        (
            format!("/db/_all_docs?include_docs=true&keys={}", urlencode(keys)),
            "rows",
        ),
        (
            "/db/_all_docs?include_docs=true&conflicts=true&startkey=%22d%22&endkey=%22doc10%22".to_string(),
            "rows",
        ),
        ("/db/_design_docs?include_docs=true".to_string(), "rows"),
        ("/db/_local_docs?include_docs=true".to_string(), "rows"),
        (
            "/db/_design/d/_view/v?include_docs=true&update_seq=true".to_string(),
            "rows",
        ),
        (
            "/db/_design/d/_view/v?startkey=%5B5%5D&endkey=%5B9,%7B%7D%5D".to_string(),
            "rows",
        ),
        ("/db/_design/d/_view/r?group=true".to_string(), "rows"),
        ("/db/_changes?include_docs=true".to_string(), "results"),
        ("/db/_changes?style=all_docs&limit=7".to_string(), "results"),
        (
            "/db/_changes?feed=longpoll&include_docs=true&since=0".to_string(),
            "results",
        ),
    ];
    for (p, list) in &paths {
        let (s, ct, j) = call(&app, "GET", p, &[], vec![]).await;
        assert_eq!((s, ct.as_str()), (200, "application/json"), "{p}");
        let (s, ct, b) = call(&app, "GET", p, &[("accept", BJ)], vec![]).await;
        assert_eq!((s, ct.as_str()), (200, BJ), "{p}");
        let v = fairdb_bjdata::decode(&b).unwrap_or_else(|e| panic!("{p}: {e}"));
        let (rows, found) = split_rows(&v, list);
        assert_eq!(rows, json_rows(serde_json::from_slice(&j).unwrap(), list), "{p}");
        for (id, d) in found {
            if d == JValue::Null || id.starts_with("_local/") || *list == "results" && id == "doc39" {
                continue;
            }
            assert_eq!(d, full(id.clone()).await, "{p}: {id}");
        }
    }
    // _bulk_get: winners from their stored bytes, a revision and a missing one as values
    let (_, _, b) = call(&app, "GET", "/db/doc03", &[], vec![]).await;
    let rev3 = serde_json::from_slice::<Value>(&b).unwrap()["_rev"]
        .as_str()
        .unwrap()
        .to_string();
    let ask = json!({"docs": [{"id": "doc01"}, {"id": "big"}, {"id": "array_apart"}, {"id": "with_att"},
                              {"id": "nope"}, {"id": "doc03", "rev": rev3}, {"id": "doc03", "rev": "9-abc"}, {"id": "doc39"}]});
    let (_, _, j) = call(
        &app,
        "POST",
        "/db/_bulk_get",
        &[("content-type", "application/json")],
        ask.to_string().into_bytes(),
    )
    .await;
    let (s, ct, b) = call(
        &app,
        "POST",
        "/db/_bulk_get",
        &[("content-type", "application/json"), ("accept", BJ)],
        ask.to_string().into_bytes(),
    )
    .await;
    assert_eq!((s, ct.as_str()), (200, BJ));
    let v = fairdb_bjdata::decode(&b).unwrap();
    let mut j: Value = serde_json::from_slice(&j).unwrap();
    let JValue::Object(top) = &v else {
        panic!("not an object")
    };
    let JValue::Array(results) = &top["results"] else {
        panic!("no results")
    };
    assert_eq!(results.len(), 8);
    for (i, r) in results.iter().enumerate() {
        let JValue::Object(r) = r else { panic!("not an object") };
        let JValue::Array(docs) = &r["docs"] else {
            panic!("no docs")
        };
        for (k, d) in docs.iter().enumerate() {
            let JValue::Object(d) = d else { panic!("not an object") };
            match d.get("ok") {
                Some(doc) => {
                    let id = r["id"].as_str().unwrap().to_string();
                    assert_eq!(doc, &full(id.clone()).await, "_bulk_get {id}");
                    j["results"][i]["docs"][k]["ok"] = json!("<doc>");
                    let mut d = d.clone();
                    d.insert("ok".into(), JValue::Str("<doc>".into()));
                    assert_eq!(Value::from(&JValue::Object(d)), j["results"][i]["docs"][k]);
                }
                None => assert_eq!(Value::from(&JValue::Object(d.clone())), j["results"][i]["docs"][k]),
            }
        }
        assert_eq!(Value::from(&r["id"]), j["results"][i]["id"]);
    }
    // a continuous feed: one value per change, then the last sequence
    let (_, ct, b) = call(
        &app,
        "GET",
        "/db/_changes?feed=continuous&since=0&limit=3&include_docs=true",
        &[("accept", BJ)],
        vec![],
    )
    .await;
    assert_eq!(ct, BJ);
    let vals = fairdb_bjdata::decode_all(&b, &Default::default()).unwrap();
    assert_eq!(vals.len(), 4);
    let (_, _, j) = call(&app, "GET", "/db/_changes?since=0&limit=3", &[], vec![]).await;
    let j: Value = serde_json::from_slice(&j).unwrap();
    for (i, v) in vals[..3].iter().enumerate() {
        let JValue::Object(o) = v else { panic!("not an object") };
        assert_eq!(o["seq"].as_str(), j["results"][i]["seq"].as_str());
        assert!(o.contains_key("doc"));
    }
    assert_eq!(
        Value::from(&vals[3]),
        json!({"last_seq": j["last_seq"], "pending": j["pending"]})
    );
    // eventsource stays text
    let (_, ct, _) = call(
        &app,
        "GET",
        "/db/_changes?feed=eventsource&since=0&limit=1",
        &[("accept", BJ)],
        vec![],
    )
    .await;
    assert_eq!(ct, "text/event-stream");
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|c| match c {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (c as char).to_string(),
            _ => format!("%{c:02X}"),
        })
        .collect()
}

/// A normal feed long enough to go out in pages gives the rows, `last_seq` and `pending` of
/// short requests chained by `since`, in JSON and in BJData, with `limit` and filters.
#[tokio::test]
async fn normal_feed_in_pages_matches_short_requests() {
    let app = setup().await;
    for i in 0..70 {
        let d = json!({"n": i, "pad": "p".repeat(i * 10)});
        call(&app, "PUT", &format!("/db/d{i:03}"), &[], d.to_string().into_bytes()).await;
    }
    // a document changed twice, and one deleted, between the others
    for id in ["d005", "d040"] {
        let (_, _, b) = call(&app, "GET", &format!("/db/{id}"), &[], vec![]).await;
        let rev = serde_json::from_slice::<Value>(&b).unwrap()["_rev"]
            .as_str()
            .unwrap()
            .to_string();
        if id == "d005" {
            call(
                &app,
                "PUT",
                &format!("/db/{id}?rev={rev}"),
                &[],
                br#"{"n":"again"}"#.to_vec(),
            )
            .await;
        } else {
            call(&app, "DELETE", &format!("/db/{id}?rev={rev}"), &[], vec![]).await;
        }
    }
    let ids: Vec<String> = (0..70).step_by(3).map(|i| format!("\"d{i:03}\"")).collect();
    let doc_ids = urlencode(&format!("[{}]", ids.join(",")));
    for extra in [
        "include_docs=true".to_string(),
        "include_docs=true&limit=40".to_string(),
        "include_docs=true&limit=16".to_string(),
        format!("include_docs=true&filter=_doc_ids&doc_ids={doc_ids}"),
        "style=all_docs".to_string(),
    ] {
        // the short requests, 7 rows each
        let (mut rows, mut since) = (Vec::new(), "0".to_string());
        let limit = extra.split("limit=").nth(1).map(|l| l.parse::<usize>().unwrap());
        let plain = extra
            .split('&')
            .filter(|p| !p.starts_with("limit="))
            .collect::<Vec<_>>()
            .join("&");
        let tail = loop {
            let (_, _, b) = call(
                &app,
                "GET",
                &format!("/db/_changes?since={since}&limit=7&{plain}"),
                &[],
                vec![],
            )
            .await;
            let v: Value = serde_json::from_slice(&b).unwrap();
            let got = v["results"].as_array().unwrap().clone();
            rows.extend(got.iter().cloned());
            since = v["last_seq"].as_str().unwrap().to_string();
            if limit.is_some_and(|l| rows.len() >= l) {
                rows.truncate(limit.unwrap());
                break None;
            }
            if got.len() < 7 {
                break Some(v);
            }
        };
        let (_, _, b) = call(&app, "GET", &format!("/db/_changes?{extra}"), &[], vec![]).await;
        let json: Value = serde_json::from_slice(&b).unwrap_or_else(|e| panic!("{extra}: {e}"));
        assert_eq!(json["results"].as_array().unwrap(), &rows, "{extra}");
        if let Some(t) = tail {
            assert_eq!(
                (&json["last_seq"], &json["pending"]),
                (&t["last_seq"], &t["pending"]),
                "{extra}"
            );
        }
        let (_, ct, b) = call(&app, "GET", &format!("/db/_changes?{extra}"), &[("accept", BJ)], vec![]).await;
        assert_eq!(ct, BJ);
        let v = Value::from(&fairdb_bjdata::decode(&b).unwrap_or_else(|e| panic!("{extra}: {e}")));
        assert_eq!(v, json, "{extra}");
    }
}

#[tokio::test]
async fn structure_of_arrays_documents_read_as_records() {
    // {"runs": records written as a structure-of-arrays}: stored as a list of records, which
    // JSON and BJData readers get back
    let app = setup().await;
    let doc = [
        b"{U\x04runs[${U\x02idUU\x02okTU\x01sSU\x03}#U\x02".as_slice(),
        b"\x07Tab\x00\x08Fcde",
        b"}",
    ]
    .concat();
    let (s, _, b) = call(&app, "PUT", "/db/soa", &[("content-type", BJ)], doc).await;
    assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    let (_, _, b) = call(&app, "GET", "/db/soa", &[], Vec::new()).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(
        v["runs"],
        json!([{"id": 7, "ok": true, "s": "ab"}, {"id": 8, "ok": false, "s": "cde"}])
    );
    let (_, ct, b) = call(&app, "GET", "/db/soa", &[("accept", BJ)], Vec::new()).await;
    assert_eq!(ct, BJ);
    let back = fairdb_bjdata::decode(&b).unwrap();
    assert!(back.to_json_string().contains(r#""s":"cde""#));
}
