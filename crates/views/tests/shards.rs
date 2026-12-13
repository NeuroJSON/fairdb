//! Views of databases of several shards answer as the database of one: map rows (ranges,
//! descending, skip, limit, keys, include_docs, linked documents) and reductions (the
//! built-ins and JavaScript, grouped at every level).

use lounge_db::{Doc, OpenOptions, UpdateOptions};
use lounge_fabric::{Db, Loopback, Remote, Shard};
use lounge_jvalue::JValue;
use lounge_views::{result_json, ViewIndex, ViewQuery, ViewResult};
use proptest::prelude::*;
use std::sync::Arc;

fn j(t: &str) -> JValue {
    serde_json::from_str::<serde_json::Value>(t).unwrap().into()
}

fn ddoc() -> ViewIndex {
    let d = j(r#"{
        "views": {
            "by_k": {"map": "function(d) { if (d.k !== undefined) emit(d.k, d.v); }", "reduce": "_sum"},
            "count": {"map": "function(d) { emit([d.g, d.k], 1); }", "reduce": "_count"},
            "stats": {"map": "function(d) { emit(d.g, d.v); }", "reduce": "_stats"},
            "distinct": {"map": "function(d) { emit(d.g, null); }", "reduce": "_approx_count_distinct"},
            "js": {"map": "function(d) { emit(d.g, d.v); }", "reduce": "function(k, v, re) { return sum(v); }"},
            "multi": {"map": "function(d) { emit(d.g, 'b'); emit(d.g, 'a'); emit(d.g, {_id: 'k' + d.g}); }"},
            "first": {"map": "function(d) { emit(d.g, d.v); }", "reduce": "_first"},
            "last": {"map": "function(d) { emit(d.g, d.v); }", "reduce": "_last"},
            "top": {"map": "function(d) { emit(d.g, d.v); }", "reduce": "_top_3"}
        }
    }"#);
    let JValue::Object(o) = d else { panic!() };
    ViewIndex::from_ddoc("_design/t", &o).unwrap().unwrap()
}

/// Four shards, the odd ones "remote": their documents and indexes reached through a
/// loopback that sends every call and answer through bytes.
fn mixed() -> Db {
    let rpc = Arc::new(Loopback::default());
    rpc.extra.lock().unwrap().push((
        "view_".into(),
        Arc::new(|d: &lounge_db::Database, op: &str, a: &JValue| lounge_views::remote::serve(d, op, a)),
    ));
    let shards = lounge_fabric::ranges(4)
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let d = lounge_db::Database::in_memory("v").unwrap();
            if i % 2 == 1 {
                let range = lounge_fabric::range_name(r);
                rpc.hold("v", &range, Arc::new(d));
                Shard::Remote(Remote {
                    db: "v".into(),
                    range,
                    node: "n2".into(),
                    rpc: rpc.clone(),
                })
            } else {
                Shard::from(d)
            }
        })
        .collect();
    Db::with_shards("v", shards).unwrap()
}

fn put(db: &Db, docs: &[(String, i64, i64, i64)]) {
    let docs: Vec<Doc> = docs
        .iter()
        .map(|(id, k, v, g)| {
            let mut d = Doc::from_json(j(&format!(r#"{{"_id":"{id}","k":{k},"v":{v},"g":{g}}}"#))).unwrap();
            if let Ok(cur) = db.get_doc(id, None) {
                d.revs = cur.revs;
                d.revs.ids.truncate(1);
            }
            d
        })
        .collect();
    db.update_docs(docs, UpdateOptions::default()).unwrap();
}

fn run(ix: &ViewIndex, db: &Db, view: &str, q: &ViewQuery) -> serde_json::Value {
    let open = |id: &str, o: &OpenOptions| db.open_doc(id, o);
    match ix.query_shards(db.shards(), &open, view, q) {
        Ok(r) => {
            let mut v = serde_json::Value::from(&result_json(&r, false));
            if let ViewResult::Reduce { .. } = r {
                v["kind"] = "reduce".into();
            }
            v
        }
        Err(e) => serde_json::json!({"error": e.to_string()}),
    }
}

fn queries() -> Vec<(&'static str, ViewQuery)> {
    let mut out = vec![
        (
            "by_k",
            ViewQuery {
                reduce: Some(false),
                ..Default::default()
            },
        ),
        ("by_k", ViewQuery::default()),
        (
            "by_k",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                group: true,
                skip: 1,
                limit: Some(3),
                descending: true,
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                reduce: Some(false),
                start_key: Some(j("-3")),
                end_key: Some(j("4")),
                skip: 2,
                limit: Some(5),
                include_docs: true,
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                reduce: Some(false),
                descending: true,
                start_key: Some(j("4")),
                end_key: Some(j("-3")),
                inclusive_end: false,
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                reduce: Some(false),
                keys: Some(vec![j("3"), j("-1"), j("3"), j("99")]),
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                keys: Some(vec![j("2"), j("0")]),
                group: true,
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                reduce: Some(false),
                keys: Some(vec![]),
                ..Default::default()
            },
        ),
        (
            "count",
            ViewQuery {
                group_level: Some(1),
                ..Default::default()
            },
        ),
        (
            "count",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        ("count", ViewQuery::default()),
        (
            "stats",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        ("stats", ViewQuery::default()),
        ("distinct", ViewQuery::default()),
        (
            "distinct",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        (
            "js",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        ("js", ViewQuery::default()),
        (
            "multi",
            ViewQuery {
                limit: Some(7),
                skip: 2,
                ..Default::default()
            },
        ),
        (
            "multi",
            ViewQuery {
                include_docs: true,
                ..Default::default()
            },
        ),
        (
            "by_k",
            ViewQuery {
                reduce: Some(true),
                keys: Some(vec![j("1")]),
                ..Default::default()
            },
        ),
        (
            "first",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        ("first", ViewQuery::default()),
        (
            "last",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
        ("last", ViewQuery::default()),
        (
            "top",
            ViewQuery {
                group: true,
                ..Default::default()
            },
        ),
    ];
    out.push((
        "by_k",
        ViewQuery {
            start_key: Some(j("5")),
            end_key: Some(j("1")),
            ..Default::default()
        },
    ));
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn shards_answer_as_one(docs in proptest::collection::vec((0u8..40, -5i64..6, -20i64..20, 0i64..4), 0..60)) {
        let docs: Vec<(String, i64, i64, i64)> = docs.into_iter().map(|(n, k, v, g)| (format!("d{n}"), k, v, g)).collect();
        let one = Db::in_memory("v", 1).unwrap();
        let four = Db::in_memory("v", 4).unwrap();
        let remote = mixed();
        // in a few batches, the later ones updating documents
        for chunk in docs.chunks(15) {
            let mut seen = std::collections::HashSet::new();
            let chunk: Vec<_> = chunk.iter().filter(|d| seen.insert(d.0.clone())).cloned().collect();
            put(&one, &chunk);
            put(&four, &chunk);
            put(&remote, &chunk);
        }
        // documents a view links to
        put(&one, &[("k1".into(), 0, 7, 9)]);
        put(&four, &[("k1".into(), 0, 7, 9)]);
        put(&remote, &[("k1".into(), 0, 7, 9)]);
        let ix = ddoc();
        for (view, q) in queries() {
            let want = run(&ix, &one, view, &q);
            prop_assert_eq!(&want, &run(&ix, &four, view, &q), "{} {:?}", view, q);
            prop_assert_eq!(&want, &run(&ix, &remote, view, &q), "remote: {} {:?}", view, q);
        }
    }
}

/// Through remote shards: queries that do not update (or update after), raw storage
/// bounds and row filters answer as on one shard; an index's info, compaction and cleanup
/// reach the remote shards; malformed operations are refused.
#[test]
fn remote_view_operations() {
    use lounge_views::{RowFilter, Update};
    use std::ops::Bound;
    let docs: Vec<(String, i64, i64, i64)> = (0..30).map(|i| (format!("d{i:02}"), i % 5, i, i % 3)).collect();
    let one = Db::in_memory("v", 1).unwrap();
    let remote = mixed();
    put(&one, &docs);
    put(&remote, &docs);
    let ix = ddoc();
    let key = |v: &str| lounge_collate::sort_key(&j(v));
    let filter = |sel: &str, resume: Option<(JValue, String, u64)>| RowFilter {
        selector: lounge_mango::Selector::parse(&j(sel)).unwrap(),
        key_names: vec![],
        needs_doc: false,
        resume,
    };
    let base = || ViewQuery {
        reduce: Some(false),
        ..Default::default()
    };
    let qs = vec![
        ViewQuery {
            update: Update::True,
            ..base()
        },
        ViewQuery {
            update: Update::False,
            ..base()
        },
        ViewQuery {
            update: Update::Lazy,
            ..base()
        },
        ViewQuery {
            raw_bounds: Some((Bound::Included(key("2")), Bound::Excluded(key("4")))),
            ..base()
        },
        ViewQuery {
            raw_bounds: Some((Bound::Excluded(key("1")), Bound::Unbounded)),
            descending: true,
            ..base()
        },
        ViewQuery {
            filter: Some(filter(r#"{"value": {"$gt": 10}}"#, None)),
            limit: Some(7),
            ..base()
        },
        ViewQuery {
            filter: Some(filter(r#"{"key": 2}"#, Some((j("2"), "d07".into(), 1)))),
            ..base()
        },
    ];
    for q in &qs {
        assert_eq!(run(&ix, &one, "by_k", q), run(&ix, &remote, "by_k", q), "{q:?}");
    }
    // the index's info gathers the remote shards'
    let info = lounge_views::info_shards(&ix, remote.shards()).unwrap();
    assert!(
        matches!(&info, JValue::Object(o) if o.contains_key("signature")),
        "{info:?}"
    );
    let remotes: Vec<&Remote> = remote
        .shards()
        .iter()
        .flat_map(|r| r.copies())
        .filter_map(|c| match c {
            Shard::Remote(r) => Some(r),
            _ => None,
        })
        .collect();
    assert_eq!(remotes.len(), 2);
    for r in &remotes {
        lounge_views::remote::remote_compact(r, &ix).unwrap();
        assert!(lounge_views::remote::remote_info(r, &ix).is_ok());
        // nothing is live: the index files go; a query builds them again
        lounge_views::remote::remote_cleanup(r, &std::collections::HashSet::new()).unwrap();
    }
    assert_eq!(run(&ix, &one, "by_k", &base()), run(&ix, &remote, "by_k", &base()));
    // malformed operations
    let d = lounge_db::Database::in_memory("x").unwrap();
    for (op, a) in [
        ("view_nope", j("{}")),
        ("view_query", j("{}")),
        ("view_query", j(r#"{"ddoc_id": "_design/t", "ddoc": 3}"#)),
        ("view_info", j(r#"{"ddoc_id": "_design/t", "ddoc": {"views": {}}}"#)),
        ("view_cleanup", j("{}")),
    ] {
        assert!(lounge_views::remote::serve(&d, op, &a).is_err(), "{op} {a:?}");
    }
    // a query's form round-trips
    for q in &qs {
        let back = lounge_views::remote::query_of(&lounge_views::remote::query(q)).unwrap();
        assert_eq!(format!("{back:?}"), format!("{q:?}"));
    }
    assert!(lounge_views::remote::result_of(&j(r#"{"rows": [[1]], "update_seq": 0}"#)).is_err());
}
