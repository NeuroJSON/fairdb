//! Structure-of-arrays containers (`[${schema}#count`, `{${schema}#count`), read as lists of
//! records as jdai-rs 0.2.0 reads them:
//! - jdai-rs's reference files (fixtures/bjdata/soa) decode to what jdai-rs reads from them;
//! - records jdai-rs writes as structure-of-arrays, interleaved and by column, decode to what
//!   jdai-rs reads back;
//! - malformed and hostile containers are errors, never panics or unbounded allocations.

use std::path::Path;

use fairdb_bjdata::{decode, decode_with, ReadOptions};
use proptest::prelude::*;
use serde_json::Value;

/// Numbers compare by value (jdai writes the double 1.0 as 1); the rest exactly.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|((k, p), (l, q))| k == l && same(p, q))
        }
        _ => a == b,
    }
}

fn fairdb_json(b: &[u8]) -> Value {
    serde_json::from_str(&decode(b).unwrap_or_else(|e| panic!("{e}")).to_json_string()).unwrap()
}

#[test]
fn reference_files_read_as_jdai_reads_them() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bjdata/soa");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "bjd") {
            let want: Value = serde_json::from_slice(&std::fs::read(p.with_extension("json")).unwrap()).unwrap();
            let got = fairdb_json(&std::fs::read(&p).unwrap());
            assert!(same(&got, &want), "{}: {got} != {want}", p.display());
            n += 1;
        }
    }
    assert_eq!(n, 14);
}

fn jdai_writes(v: &Value, soa: jdai::bjwrite::SoA) -> Vec<u8> {
    let jv = jdai::json::parse(&v.to_string()).unwrap();
    let o = jdai::bjwrite::WriteOptions {
        soa,
        ..Default::default()
    };
    assert!(jdai::bjwrite::soa_eligible(&jv, &o), "{v}");
    jdai::bjwrite::dump(&jv, &o).unwrap()
}

fn jdai_reads(b: &[u8]) -> Value {
    let v = jdai::bjdata::parse(b, &Default::default()).unwrap();
    serde_json::from_str(&jdai::json::dump(&v, &Default::default()).unwrap()).unwrap()
}

fn record() -> impl Strategy<Value = Value> {
    (
        any::<i32>(),
        -1e6f64..1e6,
        any::<bool>(),
        prop::sample::select(vec!["on", "off", "standby", ""]),
        "[a-z]{0,12}",
        prop::array::uniform2(-1000i16..1000),
    )
        .prop_map(|(id, v, ok, state, name, p)| {
            // (array fields jdai writes only from typed arrays: the reference files have them)
            serde_json::json!({"id": id, "v": v, "ok": ok, "state": state, "name": name,
                "pos": {"x": p[0], "y": p[1]}})
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn records_jdai_writes_read_back(recs in prop::collection::vec(record(), 2..40)) {
        let v = Value::Array(recs);
        for soa in [jdai::bjwrite::SoA::Row, jdai::bjwrite::SoA::Column] {
            let b = jdai_writes(&v, soa);
            prop_assert!(b.windows(2).any(|w| w == b"${"), "a structure-of-arrays container");
            let (got, want) = (fairdb_json(&b), jdai_reads(&b));
            prop_assert!(same(&got, &want), "{:?}: {} != {}", soa, got, want);
        }
    }

    #[test]
    fn mangled_containers_never_panic(recs in prop::collection::vec(record(), 2..8), at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        let mut b = jdai_writes(&Value::Array(recs), jdai::bjwrite::SoA::Row);
        let i = at.index(b.len());
        b[i] = byte;
        let _ = decode(&b);
        b.truncate(i);
        let _ = decode(&b);
    }
}

/// `[${` + schema + `#` + count, then the payload.
fn soa(schema: &[u8], count: &[u8], payload: &[u8]) -> Vec<u8> {
    [b"[${".as_slice(), schema, b"}#", count, payload].concat()
}

#[test]
fn hostile_containers_are_errors() {
    let err = |b: &[u8], what: &str| {
        let e = decode(b).expect_err(what);
        assert!(e.msg.contains(what), "{what}: {e}");
    };
    // records of no bytes, or none at all
    err(&soa(b"U\x01aZ", b"U\x05", b""), "take no bytes");
    err(b"[${}#U\x01", "an empty schema");
    // a count past the data
    err(
        &soa(b"U\x01aU", b"L\xff\xff\xff\xff\xff\xff\xff\x00", b"\x01"),
        "end of data",
    );
    // a schema of null fields beside one byte: each record would be thousands of values
    let mut s = Vec::new();
    for i in 0..2000u16 {
        s.extend(format!("U\x05f{i:04}Z").as_bytes());
    }
    s.extend(b"U\x01bU");
    let n = 60_000u32;
    let b = [soa(
        &s,
        &[b"l".as_slice(), &n.to_le_bytes()].concat(),
        &vec![0u8; n as usize],
    )]
    .concat();
    err(&b, "too many values");
    // a dictionary entry repeated by one-byte indices
    let big = "x".repeat(1 << 16);
    let mut s = b"U\x01s[$S#U\x01".to_vec();
    s.extend(b"l");
    s.extend(&(big.len() as u32).to_le_bytes());
    s.extend(big.as_bytes());
    err(&soa(&s, b"l\x00\x00\x01\x00", &vec![0u8; 1 << 16]), "too many values");
    // an N-D count with a zero extent: 2^40 empty lists from a few bytes
    err(
        &soa(
            b"U\x01aU",
            b"[$L#U\x02\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            b"",
        ),
        "too many values",
    );
    // dictionary and offset indices out of range, decreasing offsets
    err(&soa(b"U\x01s[$S#U\x01U\x01a", b"U\x01", b"\x05"), "out of range");
    err(&soa(b"U\x01s[$U]", b"U\x02", b"\x00\x05\x00\x01\x02ab"), "out of range");
    err(&soa(b"U\x01s[$U]", b"U\x02", b"\x00\x01\x00\x02\x01ab"), "decreasing");
    // text that is not UTF-8
    err(&soa(b"U\x01sSU\x02", b"U\x01", b"\xff\xfe"), "UTF-8");
    // array fields nested without bound
    let deep = [b"U\x01a".as_slice(), &[b'['; 5000], b"U", &[b']'; 5000]].concat();
    err(&soa(&deep, b"U\x01", b"\x01"), "nested too deeply");
    // text widths that add past usize
    let wide = b"U\x01aSM\xff\xff\xff\xff\xff\xff\xff\x7fU\x01bSM\xff\xff\xff\xff\xff\xff\xff\x7f";
    assert!(decode(&soa(wide, b"U\x01", b"")).is_err());
}

#[test]
fn a_small_container_by_hand() {
    // interleaved {id: uint8, ok: bool} x 2, and the same by column
    let rows = soa(b"U\x02idUU\x02okT", b"U\x02", b"\x07T\x08F");
    assert_eq!(
        fairdb_json(&rows),
        serde_json::json!([{"id": 7, "ok": true}, {"id": 8, "ok": false}])
    );
    let cols = [b"{${U\x02idUU\x02okT}#U\x02".as_slice(), b"\x07\x08TF"].concat();
    assert_eq!(fairdb_json(&cols), fairdb_json(&rows));
    // within the document, and under the depth limit like any container
    let doc = [b"{U\x01r".as_slice(), &rows, b"}"].concat();
    assert_eq!(fairdb_json(&doc)["r"][1]["id"], 8);
    let o = ReadOptions { max_depth: 1 };
    assert!(decode_with(&doc, &o).is_err());
}
