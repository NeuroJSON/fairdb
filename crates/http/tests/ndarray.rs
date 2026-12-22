//! _jpath and _region on jdaiconv's chunked volume (fixtures/jdata).

use std::path::Path;

use axum::body::Body;
use axum::http::{HeaderMap, Request};
use fairdb_http::{router, Couch};
use fairdb_jvalue::{DType, JValue};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (u16, HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status().as_u16();
    let h = resp.headers().clone();
    (status, h, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn expected(i: u64, j: u64, k: u64) -> f64 {
    let x = (i as f64 * 0.3).sin() * (j as f64 * 0.2).cos() * 100.0 + k as f64;
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && r % 2.0 != 0.0 {
        r - x.signum()
    } else {
        r
    }
}

async fn setup() -> (axum::Router, String) {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", &[], Vec::new()).await;
    let f = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/jdata/vol_zstd_chunks.json");
    let (s, _, b) = call(
        &app,
        "PUT",
        "/db/vol",
        &[("content-type", "application/json")],
        std::fs::read(f).unwrap(),
    )
    .await;
    assert_eq!(s, 201);
    let rev = serde_json::from_slice::<Value>(&b).unwrap()["rev"]
        .as_str()
        .unwrap()
        .to_string();
    (app, rev)
}

fn doubles(b: &[u8]) -> Vec<f64> {
    b.chunks(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect()
}

#[tokio::test]
async fn jpath_reads_one_member() {
    let (app, _) = setup().await;
    let (s, _, b) = call(&app, "GET", "/db/vol/_jpath/$.subject", &[], Vec::new()).await;
    assert_eq!(
        (s, serde_json::from_slice::<Value>(&b).unwrap()),
        (200, json!("sub-01"))
    );
    let (_, _, b) = call(&app, "GET", "/db/vol/_jpath/$.meta.voxel", &[], Vec::new()).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&b).unwrap()["_ArrayData_"],
        json!([1, 1, 1.5])
    );
    let (_, _, b) = call(&app, "GET", "/db/vol/_jpath/$.vol._ArraySize_[2]", &[], Vec::new()).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!(32));
    // a tile, by its index: base64 in JSON, bytes in BJData
    let (_, _, b) = call(&app, "GET", "/db/vol/_jpath/$.vol._ArrayZipData_[3]", &[], Vec::new()).await;
    assert!(serde_json::from_slice::<Value>(&b).unwrap().is_string());
    let (_, _, b) = call(
        &app,
        "GET",
        "/db/vol/_jpath/$.vol._ArrayZipData_[3]",
        &[("accept", "application/bjdata")],
        Vec::new(),
    )
    .await;
    assert!(matches!(fairdb_bjdata::decode(&b).unwrap(), JValue::NdArray(_)));
    assert_eq!(call(&app, "GET", "/db/vol/_jpath/$.nope", &[], Vec::new()).await.0, 404);
    assert_eq!(call(&app, "GET", "/db/vol/_jpath/nope", &[], Vec::new()).await.0, 400);
}

#[tokio::test]
async fn region_reads() {
    let (app, _) = setup().await;
    // a block across tile boundaries, as raw bytes
    let (s, h, b) = call(
        &app,
        "GET",
        "/db/vol/_region/$.vol?r=10:20,14:18,0:32",
        &[("accept", "application/octet-stream")],
        Vec::new(),
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(
        (h["x-jdata-type"].to_str().unwrap(), h["x-jdata-size"].to_str().unwrap()),
        ("double", "10,4,32")
    );
    let v = doubles(&b);
    let mut n = 0;
    for i in 10..20 {
        for j in 14..18 {
            for k in 0..32 {
                assert_eq!(v[n], expected(i, j, k));
                n += 1;
            }
        }
    }
    // a single voxel, as JSON (a JData annotation)
    let (_, _, b) = call(&app, "GET", "/db/vol/_region/$.vol?r=5,6,7", &[], Vec::new()).await;
    let j: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(j["_ArraySize_"], json!([1, 1, 1]));
    assert_eq!(j["_ArrayData_"][0].as_f64().unwrap(), expected(5, 6, 7));
    // a plane, as BJData, with open-ended ranges
    let (_, _, b) = call(
        &app,
        "GET",
        "/db/vol/_region/$.vol?r=3,:,16:",
        &[("accept", "application/bjdata")],
        Vec::new(),
    )
    .await;
    let JValue::NdArray(a) = fairdb_bjdata::decode(&b).unwrap() else {
        panic!("a typed array")
    };
    assert_eq!((a.dtype, a.dims.clone()), (DType::Float64, vec![1, 32, 16]));
    assert_eq!(doubles(&a.data)[17], expected(3, 1, 17));
    for bad in ["r=0:40,:,:", "r=1,2", "r=a:b,:,:"] {
        assert_eq!(
            call(&app, "GET", &format!("/db/vol/_region/$.vol?{bad}"), &[], Vec::new())
                .await
                .0,
            400,
            "{bad}"
        );
    }
    assert_eq!(
        call(&app, "GET", "/db/vol/_region/$.subject", &[], Vec::new()).await.0,
        400
    );
}

#[tokio::test]
async fn region_writes_make_revisions() {
    let (app, rev) = setup().await;
    let block: Vec<u8> = (0..8).flat_map(|x| (-(x as f64)).to_le_bytes()).collect();
    let path = format!("/db/vol/_region/$.vol?rev={rev}&r=0:2,0:2,30:32");
    let (s, _, b) = call(
        &app,
        "PUT",
        &path,
        &[("content-type", "application/octet-stream")],
        block,
    )
    .await;
    assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    let rev2 = serde_json::from_slice::<Value>(&b).unwrap()["rev"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(rev2.starts_with("2-"));
    let (_, _, b) = call(
        &app,
        "GET",
        "/db/vol/_region/$.vol?r=0:2,0:2,29:32",
        &[("accept", "application/octet-stream")],
        Vec::new(),
    )
    .await;
    let v = doubles(&b);
    assert_eq!(
        v,
        [
            expected(0, 0, 29),
            -0.0,
            -1.0,
            expected(0, 1, 29),
            -2.0,
            -3.0,
            expected(1, 0, 29),
            -4.0,
            -5.0,
            expected(1, 1, 29),
            -6.0,
            -7.0
        ]
    );
    // the rest is unchanged, and the old revision reads as before
    let (_, _, b) = call(
        &app,
        "GET",
        &format!("/db/vol/_region/$.vol?r=31,31,31&rev={rev}"),
        &[("accept", "application/octet-stream")],
        Vec::new(),
    )
    .await;
    assert_eq!(doubles(&b), [expected(31, 31, 31)]);
    let (_, _, b) = call(
        &app,
        "GET",
        &format!("/db/vol/_region/$.vol?r=0,0,31&rev={rev}"),
        &[("accept", "application/octet-stream")],
        Vec::new(),
    )
    .await;
    assert_eq!(doubles(&b), [expected(0, 0, 31)]);
    // and the document still reads as a JData document jdai can decode (only one tile changed)
    let (_, _, b) = call(&app, "GET", "/db/vol", &[], Vec::new()).await;
    let d: Value = serde_json::from_slice(&b).unwrap();
    let f: Value = serde_json::from_slice(
        &std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/jdata/vol_zstd_chunks.json"))
            .unwrap(),
    )
    .unwrap();
    let (new, old) = (
        d["vol"]["_ArrayZipData_"].as_array().unwrap(),
        f["vol"]["_ArrayZipData_"].as_array().unwrap(),
    );
    assert_eq!(new.iter().zip(old).filter(|(a, b)| a != b).count(), 1);
    // a stale rev, a wrong size, a BJData body of the wrong type
    assert_eq!(call(&app, "PUT", &path, &[], vec![0; 64]).await.0, 409);
    let p2 = format!("/db/vol/_region/$.vol?rev={rev2}&r=0,0,0");
    assert_eq!(call(&app, "PUT", &p2, &[], vec![0; 7]).await.0, 400);
    let wrong = fairdb_bjdata::encode(
        &JValue::NdArray(Box::new(fairdb_jvalue::NdArray {
            dtype: DType::Int8,
            dims: vec![1],
            order: fairdb_jvalue::Order::RowMajor,
            complex: false,
            data: vec![1],
        })),
        &fairdb_bjdata::WriteOptions::storage(),
    )
    .unwrap();
    assert_eq!(
        call(&app, "PUT", &p2, &[("content-type", "application/bjdata")], wrong)
            .await
            .0,
        400
    );
    let right = fairdb_bjdata::encode(
        &JValue::NdArray(Box::new(fairdb_jvalue::NdArray {
            dtype: DType::Float64,
            dims: vec![1],
            order: fairdb_jvalue::Order::RowMajor,
            complex: false,
            data: 9.5f64.to_le_bytes().to_vec(),
        })),
        &fairdb_bjdata::WriteOptions::storage(),
    )
    .unwrap();
    assert_eq!(
        call(&app, "PUT", &p2, &[("content-type", "application/bjdata")], right)
            .await
            .0,
        201
    );
    let (_, _, b) = call(
        &app,
        "GET",
        "/db/vol/_region/$.vol?r=0,0,0",
        &[("accept", "application/octet-stream")],
        Vec::new(),
    )
    .await;
    assert_eq!(doubles(&b), [9.5]);
}

#[tokio::test]
async fn hostile_declared_sizes_are_refused() {
    // a 16-byte payload declaring 8 TiB of doubles, and one whose size overflows u64: each read
    // is a 400, where the first used to end the server (jdai-rs's 8c4cb4d and 3b71c9a)
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", &[], Vec::new()).await;
    for (id, size) in [("big", "[1099511627776]"), ("wrap", "[4294967296,4294967296,2]")] {
        let doc = format!(
            r#"{{"a":{{"_ArrayType_":"double","_ArraySize_":{size},"_ArrayZipType_":"zlib","_ArrayZipData_":"eJxjYEAFAAAQAAE="}}}}"#
        );
        let (s, _, _) = call(
            &app,
            "PUT",
            &format!("/db/{id}"),
            &[("content-type", "application/json")],
            doc.into(),
        )
        .await;
        assert!(s == 201 || s == 400, "{id}: {s}");
        let (s, _, b) = call(&app, "GET", &format!("/db/{id}/_region/$.a"), &[], Vec::new()).await;
        assert!(s == 400 || s == 404, "{id}: {s} {}", String::from_utf8_lossy(&b));
    }
    // a range bound at u64's end is a bad request, not an overflow
    let (app, _) = setup().await;
    let (s, _, _) = call(
        &app,
        "GET",
        "/db/vol/_region/$.vol?r=18446744073709551615,0,0",
        &[],
        Vec::new(),
    )
    .await;
    assert_eq!(s, 400);
    let (s, _, _) = call(&app, "GET", "/_up", &[], Vec::new()).await;
    assert_eq!(s, 200, "still up");
}
