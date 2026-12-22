//! Less common corners of the format, byte by byte: counted containers, typed objects,
//! dimension lists, `skip`, and the errors around them.

use fairdb_bjdata::{decode, decode_all, decode_at, decode_with, encode, skip, ReadOptions, WriteOptions};
use fairdb_jvalue::{DType, JValue, NdArray, Order};
use serde_json::json;

fn j(b: &[u8]) -> serde_json::Value {
    serde_json::Value::from(&decode(b).unwrap_or_else(|e| panic!("{b:?}: {e}")))
}

fn err(b: &[u8]) -> String {
    match decode(b) {
        Ok(v) => panic!("{b:?} decoded to {v:?}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn streams() {
    let o = ReadOptions::default();
    let all = decode_all(b"i\x01Ni\x02N", &o).unwrap();
    assert_eq!(all, vec![JValue::Int(1), JValue::Int(2)]);
    let mut at = 2;
    assert_eq!(decode_at(b"i\x01i\x02", &mut at, &o).unwrap(), JValue::Int(2));
    assert_eq!(at, 4);
    assert!(decode_all(b"i\x01[", &o).is_err());
}

#[test]
fn counted_containers() {
    assert_eq!(j(b"[#U\x02i\x01i\x02"), json!([1, 2]));
    assert_eq!(j(b"{#U\x01U\x01ai\x07"), json!({"a": 7}));
    assert_eq!(j(b"{$i#U\x02U\x01a\x05U\x01b\x06"), json!({"a": 5, "b": 6}));
    assert_eq!(j(b"[$C#U\x02ab"), json!("ab"));
    assert_eq!(j(b"C\x41"), json!("A"));
    assert!(err(b"[#U\x09i\x01").contains("count"));
    assert!(err(b"{#U\x09U\x01ai\x01").contains("count"));
    assert!(err(b"{$[#U\x01").contains("not allowed"));
    // structure-of-arrays containers are read (tests/soa.rs); cut short, they are errors
    assert!(!err(b"{${").is_empty());
    assert!(!err(b"[${").is_empty());
    assert!(err(b"{$iU").contains("without a count"));
    assert!(err(b"[$iU").contains("without a count"));
    assert!(err(b"[$S#U\x01").contains("not allowed"));
    assert!(!err(b"[#S").is_empty());
    assert!(!err(b"[$U#[S]").is_empty());
}

#[test]
fn dimension_lists() {
    // counted dims, typed dims, nested (column-major) dims
    let v = decode(b"[$U#[#U\x02U\x02U\x01\x01\x02").unwrap();
    let JValue::NdArray(a) = v else { panic!() };
    assert_eq!(a.dims, vec![2, 1]);
    let v = decode(b"[$U#[$U#U\x02\x01\x02\x07\x08").unwrap();
    let JValue::NdArray(a) = v else { panic!() };
    assert_eq!((a.dims.clone(), a.data.clone()), (vec![1, 2], vec![7, 8]));
    let v = decode(b"[$U#[#U\x01[U\x02U\x01]\x01\x02").unwrap();
    let JValue::NdArray(a) = v else { panic!() };
    assert_eq!((a.dims.clone(), a.order), (vec![2, 1], Order::ColMajor));
    assert!(err(b"[$U#[#U\x02[U\x02]U\x01]").contains("column-major"));
    assert!(err(b"[$U#[i\xff]").contains("negative"));
    assert!(err(b"[$U#[#U\x01i\xff").contains("negative"));
    assert!(err(b"[$U#[$U\x02").contains("without a count"));
    assert!(err(b"[$U#[L\xff\xff\xff\xff\xff\xff\xff\x7fL\xff\xff\xff\xff\xff\xff\xff\x7f]").contains("large"));
}

#[test]
fn skipping() {
    let o = ReadOptions::default();
    for b in [
        &b"[#U\x02i\x01i\x02"[..],
        b"{$i#U\x01U\x01a\x05",
        b"{#U\x01U\x01ai\x07",
        b"[$U#U\x02\x01\x02",
        b"[i\x01N[]]",
        b"{U\x01a{U\x01bZ}}",
    ] {
        let mut at = 0;
        let r = skip(b, &mut at, &o).unwrap();
        assert_eq!((r, at), (0..b.len(), b.len()), "{b:?}");
    }
    for b in [
        &b"[#U\x09i\x01"[..],
        b"{#U\x09U\x01ai\x01",
        b"[i\x01",
        b"{U\x01aNi\x01}",
    ] {
        let mut at = 0;
        assert!(skip(b, &mut at, &o).is_err(), "{b:?}");
    }
}

#[test]
fn high_precision_numbers() {
    assert_eq!(j(b"HU\x031.5"), json!(1.5));
    for bad in [&b"HU\x021."[..], b"HU\x021e", b"HU\x02--", b"HU\x0201", b"HU\x01x"] {
        assert!(decode(bad).is_err() || j(bad).is_string(), "{bad:?}");
    }
    assert_eq!(j(b"HU\x041e+5").to_string(), "1e+5");
}

#[test]
fn encoder_corners() {
    let o = WriteOptions::default();
    // booleans as an N-D array go out as nested T/F lists
    let b = NdArray {
        dtype: DType::Bool,
        dims: vec![2, 2],
        order: Order::RowMajor,
        complex: false,
        data: vec![1, 0, 0, 1],
    };
    let out = encode(&JValue::NdArray(Box::new(b.clone())), &o).unwrap();
    assert_eq!(out, b"[[TF][FT]]");
    let scalar = NdArray {
        dims: vec![],
        data: vec![1],
        ..b.clone()
    };
    assert_eq!(encode(&JValue::NdArray(Box::new(scalar)), &o).unwrap(), b"T");
    let col = NdArray {
        order: Order::ColMajor,
        ..b.clone()
    };
    assert!(encode(&JValue::NdArray(Box::new(col)), &o).is_err());
    let complex = NdArray {
        dtype: DType::Float64,
        complex: true,
        dims: vec![1],
        data: vec![0; 16],
        ..b.clone()
    };
    assert!(encode(&JValue::NdArray(Box::new(complex)), &o).is_err());
    let short = NdArray {
        dtype: DType::Float64,
        dims: vec![3],
        data: vec![0; 8],
        ..b.clone()
    };
    assert!(encode(&JValue::NdArray(Box::new(short)), &o).is_err());
    let chars = NdArray {
        dtype: DType::Char,
        dims: vec![2],
        data: b"hi".to_vec(),
        ..b.clone()
    };
    let out = encode(&JValue::NdArray(Box::new(chars)), &o).unwrap();
    assert_eq!(serde_json::Value::from(&decode(&out).unwrap()), json!("hi"));
    let empty = NdArray {
        dtype: DType::UInt8,
        dims: vec![0],
        data: vec![],
        ..b
    };
    let out = encode(&JValue::NdArray(Box::new(empty)), &o).unwrap();
    assert!(decode(&out).is_ok());
}

/// Every path of a value (and a few that lead nowhere).
fn paths(v: &serde_json::Value, prefix: Vec<String>, out: &mut Vec<Vec<String>>) {
    out.push(prefix.clone());
    let mut p = prefix.clone();
    p.push("nope".into());
    out.push(p);
    match v {
        serde_json::Value::Object(o) => {
            for (k, x) in o {
                let mut p = prefix.clone();
                p.push(k.clone());
                paths(x, p, out);
            }
        }
        serde_json::Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                let mut p = prefix.clone();
                p.push(i.to_string());
                paths(x, p, out);
            }
            let mut p = prefix.clone();
            p.push(a.len().to_string());
            out.push(p);
        }
        _ => {}
    }
}

fn reference(v: &JValue, path: &[String]) -> Option<JValue> {
    let mut cur = v.clone();
    for p in path {
        cur = match cur {
            JValue::Object(o) => o.get(p.as_str())?.clone(),
            JValue::Array(a) => a.get(p.parse::<usize>().ok()?)?.clone(),
            JValue::NdArray(a) => match a.to_nested()? {
                JValue::Array(items) => items.get(p.parse::<usize>().ok()?)?.clone(),
                _ => return None,
            },
            _ => return None,
        };
    }
    Some(cur)
}

#[test]
fn lazy_paths_agree_with_decoding() {
    let doc = json!({
        "a": 1, "s": "text", "n": null, "nest": {"x": [1, 2, {"y": "z"}], "e": {}, "l": []},
        "nums": [1, 2, 3, 4], "mat": [[1, 2], [3, 4]], "f": [1.5, 2.5], "mixed": [1, "a", null, [true]],
        "big": {"k0": 0, "k1": 1, "k2": {"deep": {"deeper": [0, {"x": 1}]}}}
    });
    let mut all = Vec::new();
    paths(&doc, Vec::new(), &mut all);
    let v: JValue = doc.into();
    let o = ReadOptions::default();
    for opts in [
        WriteOptions::storage(),
        WriteOptions::jdai_default(),
        WriteOptions::jdai_compact(),
    ] {
        let bytes = encode(&v, &opts).unwrap();
        let decoded = decode(&bytes).unwrap();
        for p in &all {
            let steps: Vec<fairdb_bjdata::Step> = p.iter().map(|s| fairdb_bjdata::Step::Key(s)).collect();
            let got = fairdb_bjdata::get_path(&bytes, &steps, &o).unwrap();
            let want = reference(&decoded, p);
            assert_eq!(
                got.as_ref().map(|x| x.to_json_string()),
                want.as_ref().map(|x| x.to_json_string()),
                "{p:?}"
            );
        }
        // index steps
        let got = fairdb_bjdata::get_path(
            &bytes,
            &[fairdb_bjdata::Step::Key("nums"), fairdb_bjdata::Step::Index(2)],
            &o,
        )
        .unwrap();
        assert_eq!(got.map(|x| x.to_json_string()), Some("3".into()));
        assert_eq!(
            fairdb_bjdata::get_path(&bytes, &[fairdb_bjdata::Step::Index(0)], &o).unwrap(),
            None
        );
    }
    // counted containers, and damaged data
    let counted = b"{#U\x02U\x01ai\x01U\x01b[#U\x02i\x07i\x08";
    let s = |k| fairdb_bjdata::Step::Key(k);
    assert_eq!(
        fairdb_bjdata::get_path(counted, &[s("b"), s("1")], &o).unwrap(),
        Some(JValue::Int(8))
    );
    assert_eq!(fairdb_bjdata::get_path(counted, &[s("b"), s("2")], &o).unwrap(), None);
    assert_eq!(fairdb_bjdata::get_path(counted, &[s("c")], &o).unwrap(), None);
    assert!(fairdb_bjdata::get_path(b"{U\x01a", &[s("b")], &o).is_err());
    assert!(fairdb_bjdata::get_path(b"{#U\x09U\x01a", &[s("b")], &o).is_err());
}

/// Found by the fuzzer: `[$C#[]` (no dimensions) re-encoded as a string, so a second
/// encode differed from the first. An empty dimension list now reads as `[1]`, as in jdai.
#[test]
fn empty_dimension_list_reads_as_one_element() {
    let o = ReadOptions::default();
    let data = b"{U\x03_i9[$C#[$C#U\x00{U\x03_C#[$C#U\x00}";
    let v = decode_with(data, &o).unwrap();
    for wo in [WriteOptions::default(), WriteOptions::storage()] {
        let e1 = encode(&v, &wo).unwrap();
        let e2 = encode(&decode_with(&e1, &o).unwrap(), &wo).unwrap();
        assert_eq!(e1, e2);
    }
    let JValue::Object(m) = v else { panic!() };
    assert_eq!(m["_i9"], JValue::Str("{".into()));
    let JValue::NdArray(a) = decode_with(b"[$U#[]\x07", &o).unwrap() else {
        panic!()
    };
    assert_eq!((a.dims.as_slice(), a.data.as_slice()), (&[1u64][..], &[7u8][..]));
}

/// Counted and typed containers (`{#n`, `[#n`, `[$t#n`), written as JSON straight from the
/// bytes as the decoded value writes, and reached by path (an array's item by a key of
/// digits too).
#[test]
fn counted_containers_as_json_and_by_path() {
    use fairdb_bjdata::{get_path, write_json_members, write_json_value, ReadOptions, Step};
    let ro = ReadOptions::default();
    let key = |k: &str| [vec![b'U', k.len() as u8], k.as_bytes().to_vec()].concat();
    // {#U3 "a": [#U2 i1 SU1x], "b": [$i#U3 1 2 3], "c": {#U1 "d": T}}
    let mut b = vec![b'{', b'#', b'U', 3];
    b.extend(key("a"));
    b.extend([b'[', b'#', b'U', 2, b'i', 1, b'S', b'U', 1, b'x']);
    b.extend(key("b"));
    b.extend([b'[', b'$', b'i', b'#', b'U', 3, 1, 2, 3]);
    b.extend(key("c"));
    b.extend([b'{', b'#', b'U', 1]);
    b.extend(key("d"));
    b.push(b'T');
    // a typed array is not written from the bytes (the caller decodes it): the same
    // document without it, {#U2 "a": [...], "c": {...}}
    let mut plain = vec![b'{', b'#', b'U', 2];
    plain.extend(key("a"));
    plain.extend([b'[', b'#', b'U', 2, b'i', 1, b'S', b'U', 1, b'x']);
    plain.extend(key("c"));
    plain.extend([b'{', b'#', b'U', 1]);
    plain.extend(key("d"));
    plain.push(b'T');
    let v = fairdb_bjdata::decode(&plain).unwrap();
    let mut direct = Vec::new();
    write_json_value(&plain, &ro, &mut direct).unwrap();
    assert_eq!(String::from_utf8(direct).unwrap(), v.to_json_string());
    let mut members = b"{".to_vec();
    let n = write_json_members(&plain, &ro, &mut members).unwrap();
    members.push(b'}');
    assert_eq!(n, 2);
    assert_eq!(String::from_utf8(members).unwrap(), v.to_json_string());
    let mut none = Vec::new();
    assert!(write_json_value(&b, &ro, &mut none).is_none() && none.is_empty());
    // by path: into counted objects and arrays, an item by index or by digits
    let at = |p: &[Step]| get_path(&b, p, &ro).unwrap().map(|x| x.to_json_string());
    assert_eq!(at(&[Step::Key("a"), Step::Index(1)]).as_deref(), Some("\"x\""));
    assert_eq!(at(&[Step::Key("a"), Step::Key("0")]).as_deref(), Some("1"));
    assert_eq!(at(&[Step::Key("a"), Step::Key("9")]), None);
    assert_eq!(at(&[Step::Key("b"), Step::Index(2)]).as_deref(), Some("3"));
    assert_eq!(at(&[Step::Key("c"), Step::Key("d")]).as_deref(), Some("true"));
    assert_eq!(at(&[Step::Key("c"), Step::Key("zz")]), None);
    assert_eq!(at(&[Step::Key("nope")]), None);
    // counts past the end, and a no-op between a key and its value: refused
    assert!(fairdb_bjdata::decode(&[b'{', b'#', b'U', 200]).is_err());
    let mut bad = vec![b'{'];
    bad.extend(key("a"));
    bad.extend(*b"NT}");
    assert!(fairdb_bjdata::decode(&bad).is_err());
    let mut out = Vec::new();
    assert!(write_json_value(&[b'[', b'#', b'U', 200], &ro, &mut out).is_none());
}
