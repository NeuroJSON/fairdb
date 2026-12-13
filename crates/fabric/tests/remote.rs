//! Remote shards through the loopback (every call and answer through bytes): attachments,
//! N-D array payloads, `_local` documents, errors and validators cross as they are.

use std::sync::Arc;

use fairdb_db::{Database, Doc, Error, OpenOptions, UpdateOptions};
use fairdb_fabric::{Db, Loopback, Remote, Shard};
use fairdb_jvalue::JValue;

fn j(t: &str) -> JValue {
    serde_json::from_str::<serde_json::Value>(t).unwrap().into()
}

/// Two shards, both remote.
fn remote() -> Db {
    let rpc = Arc::new(Loopback::default());
    let shards = fairdb_fabric::ranges(2)
        .into_iter()
        .map(|r| {
            let range = fairdb_fabric::range_name(r);
            rpc.hold("r", &range, Arc::new(Database::in_memory("r").unwrap()));
            Shard::Remote(Remote {
                db: "r".into(),
                range,
                node: "n2".into(),
                rpc: rpc.clone(),
            })
        })
        .collect();
    Db::with_shards("r", shards).unwrap()
}

#[test]
fn attachments_payloads_and_local_documents() {
    let db = remote();
    let text = "hello world, ".repeat(50);
    let doc = Doc::from_json(j(&format!(
        r#"{{"_id":"a","_attachments":{{"t.txt":{{"content_type":"text/plain","data":"{}"}}}},
            "arr":{{"_ArrayType_":"double","_ArraySize_":[2,2],"_ArrayData_":[1,2,3,4]}}}}"#,
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &text)
    )))
    .unwrap();
    let r = db
        .update_docs(vec![doc], UpdateOptions::default())
        .unwrap()
        .remove(0)
        .unwrap();
    assert_eq!(r.pos, 1);
    let a = db.attachment("a", None, "t.txt").unwrap();
    assert!(a.gzip, "stored gzip-encoded on the remote shard");
    assert_eq!(db.attachment_data("a", &a, None).unwrap(), text.as_bytes());
    assert_eq!(db.attachment_data("a", &a, Some((6, 11))).unwrap(), b"world");
    assert_eq!(db.attachment_raw("a", &a).unwrap().len() as u64, a.encoded_length);
    // the document with its attachment data, and its array rendered as JData
    let d = db
        .open_doc(
            "a",
            &OpenOptions {
                attachments: true,
                revs: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(d["_attachments"].get("t.txt").and_then(|t| t.get("data")).is_some());
    assert_eq!(d.get("_revisions").and_then(|r| r.get("start")), Some(&JValue::Int(1)));
    let mut v = db
        .get_path("a", None, &[fairdb_bjdata::Step::Key("arr")])
        .unwrap()
        .unwrap();
    db.render_value("a", &mut v, false).unwrap();
    assert!(v.get("_ArrayType_").is_some(), "{v:?}");
    // an update with a stub keeps the attachment
    let mut cur = db.get_doc("a", None).unwrap();
    cur.revs.ids.truncate(1);
    for a in &mut cur.atts {
        a.data = fairdb_db::AttData::Stub;
    }
    cur.body.insert("x".into(), JValue::Int(1));
    let r2 = db
        .update_docs(vec![cur], UpdateOptions::default())
        .unwrap()
        .remove(0)
        .unwrap();
    assert_eq!(r2.pos, 2);
    assert_eq!(db.attachment("a", None, "t.txt").unwrap().revpos, 1);
    // _local documents
    let l = Doc::from_json(j(r#"{"_id":"_local/x","v":1}"#)).unwrap();
    assert_eq!(db.put_local(&l).unwrap().to_string(), "0-1");
    assert_eq!(db.get_local("_local/x").unwrap()["v"], JValue::Int(1));
}

#[test]
fn errors_and_validators_cross() {
    let db = remote();
    // a conflict, a missing document, a bad id: the same errors as from a local shard
    let put = |t: &str| db.update_docs(vec![Doc::from_json(j(t)).unwrap()], UpdateOptions::default());
    put(r#"{"_id":"c"}"#).unwrap().remove(0).unwrap();
    assert!(matches!(put(r#"{"_id":"c"}"#).unwrap().remove(0), Err(Error::Conflict)));
    assert!(matches!(db.get_doc("nope", None), Err(Error::NotFound("missing"))));
    // a validator that cannot be sent is refused, not skipped
    struct Local;
    impl fairdb_db::Validator for Local {
        fn validate(&self, _: &Doc, _: Option<&Doc>) -> Result<(), Error> {
            Ok(())
        }
    }
    let r = db.update_docs_with(
        vec![Doc::from_json(j(r#"{"_id":"v"}"#)).unwrap()],
        UpdateOptions::default(),
        &Local,
    );
    assert!(r.is_err());
    // a shard nobody holds: unavailable
    let lost = Db::with_shards(
        "gone",
        vec![Shard::Remote(Remote {
            db: "gone".into(),
            range: "00000000-ffffffff".into(),
            node: "n9".into(),
            rpc: Arc::new(Loopback::default()),
        })],
    )
    .unwrap();
    assert!(matches!(lost.info(), Err(Error::Unavailable(_))));
}

#[test]
fn errors_of_other_kinds_keep_their_name_and_status() {
    use fairdb_fabric::wire;
    let e = Error::from_parts_status(500, "os_process_error", "timed out");
    let back = wire::error_of(&wire::decode(&wire::encode(&wire::error(&e)).unwrap()).unwrap());
    assert_eq!(
        (back.status(), back.error(), back.reason()),
        (500, "os_process_error", "timed out".to_string())
    );
    let c = wire::error_of(&wire::error(&Error::Conflict));
    assert!(matches!(c, Error::Conflict));
    let q = Error::from_parts_status(400, "query_parse_error", "bad");
    assert_eq!((q.status(), q.error()), (400, "query_parse_error"));
}

/// Every shard operation answers through remote shards as through local ones, on the same
/// documents (conflicts, deletions, attachments, `_local` documents).
#[test]
fn remote_and_local_shards_answer_alike() {
    let remote_db = remote();
    let local_db = Db::sharded(
        "r",
        vec![Database::in_memory("l1").unwrap(), Database::in_memory("l2").unwrap()],
    )
    .unwrap();
    let text = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "file text ".repeat(20));
    for db in [&remote_db, &local_db] {
        let docs: Vec<Doc> = (0..12)
            .map(|i| {
                Doc::from_json(j(&format!(
                    r#"{{"_id":"d{i:02}","n":{i},"meta":{{"name":"doc {i}","tags":["a","b"]}}}}"#
                )))
                .unwrap()
            })
            .collect();
        db.update_docs(docs, UpdateOptions::default()).unwrap();
        let att = Doc::from_json(j(&format!(
            r#"{{"_id":"att","_attachments":{{"f.txt":{{"content_type":"text/plain","data":"{text}"}}}}}}"#
        )))
        .unwrap();
        db.update_docs(vec![att], UpdateOptions::default()).unwrap();
        // a conflict, by replicated edits
        for r in ["1-aaaa", "1-bbbb"] {
            let d = Doc::from_json(j(&format!(r#"{{"_id":"conf","_rev":"{r}","v":"{r}"}}"#))).unwrap();
            db.update_docs(
                vec![d],
                UpdateOptions {
                    new_edits: false,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        // a deletion
        let rev = db.get_doc("d11", None).unwrap().rev().unwrap().clone();
        let del = Doc::from_json(j(&format!(r#"{{"_id":"d11","_rev":"{rev}","_deleted":true}}"#))).unwrap();
        db.update_docs(vec![del], UpdateOptions::default()).unwrap();
        db.put_local(&Doc::from_json(j(r#"{"_id":"_local/x","k":1}"#)).unwrap())
            .unwrap();
        db.set_security(&j(r#"{"members":{"names":["u"]}}"#)).unwrap();
    }
    let both = |f: &dyn Fn(&Db) -> String| {
        let (a, b) = (f(&remote_db), f(&local_db));
        assert_eq!(a, b);
        a
    };
    let o = OpenOptions::default();
    let list: Vec<(String, Option<fairdb_revtree::Rev>)> = ["d01", "d05", "nope", "d11", "conf", "att"]
        .iter()
        .map(|s| (s.to_string(), None))
        .collect();
    both(&|db| format!("{:?}", db.open_docs(&list, &o).unwrap()));
    both(&|db| {
        let t: Vec<Option<String>> = db
            .open_docs_text(&list, &o)
            .unwrap()
            .into_iter()
            .map(|r| {
                r.ok()
                    .map(|t| serde_json::from_slice::<serde_json::Value>(&t).unwrap().to_string())
            })
            .collect();
        format!("{t:?}")
    });
    both(&|db| {
        let t: Vec<Option<String>> = db
            .open_docs_bjdata(&list, &o)
            .unwrap()
            .into_iter()
            .map(|r| {
                r.ok()
                    .map(|b| serde_json::Value::from(&fairdb_bjdata::decode(&b).unwrap()).to_string())
            })
            .collect();
        format!("{t:?}")
    });
    both(&|db| {
        format!(
            "{:?}",
            db.open_revs("conf", &fairdb_db::OpenRevs::All, false, &o).unwrap()
        )
    });
    both(&|db| {
        let t = db.open_revs_text("conf", &fairdb_db::OpenRevs::All, false, &o).unwrap();
        format!(
            "{:?}",
            t.into_iter()
                .map(|r| r.map(|b| String::from_utf8(b).unwrap()))
                .collect::<Vec<_>>()
        )
    });
    both(&|db| {
        let l = vec![
            ("conf".to_string(), fairdb_db::OpenRevs::All),
            ("d02".to_string(), fairdb_db::OpenRevs::All),
        ];
        let t = db.open_revs_texts(&l, true, &o).unwrap();
        format!(
            "{:?}",
            t.into_iter()
                .map(|v| v
                    .into_iter()
                    .map(|r| r.map(|b| String::from_utf8(b).unwrap()))
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>()
        )
    });
    both(&|db| {
        let revs = vec!["1-aaaa".parse().unwrap(), "2-cccc".parse().unwrap()];
        format!(
            "{:?}",
            db.revs_diffs(&[("conf".into(), revs), ("zz".into(), vec!["1-x".parse().unwrap()])])
                .unwrap()
        )
    });
    both(&|db| {
        format!(
            "{:?}",
            db.get_path(
                "d03",
                None,
                &[fairdb_bjdata::Step::Key("meta"), fairdb_bjdata::Step::Key("name")]
            )
            .unwrap()
        )
    });
    both(&|db| format!("{:?}", db.get_path("nope", None, &[fairdb_bjdata::Step::Key("n")])));
    both(&|db| format!("{:?}", db.raw_fields("d04").unwrap()));
    both(&|db| format!("{:?}", db.fields_of("d04").unwrap().is_some()));
    // numbers compared as JSON (a remote answer's integers may come back of another kind)
    both(&|db| serde_json::Value::from(&db.doc_size("att", None).unwrap()).to_string());
    both(&|db| serde_json::Value::from(&JValue::Array(db.largest("", 3).unwrap())).to_string());
    both(&|db| {
        format!(
            "{:?}",
            db.local_docs(&Default::default())
                .unwrap()
                .rows
                .iter()
                .map(|r| r.id.clone())
                .collect::<Vec<_>>()
        )
    });
    both(&|db| {
        let keys: Vec<String> = ["d07", "nope", "d11", "conf"].iter().map(|s| s.to_string()).collect();
        let r = db.all_docs_keys_with(&keys, true, &o).unwrap();
        format!(
            "{:?}",
            r.rows
                .iter()
                .map(|r| (r.id.clone(), r.deleted, r.doc.is_some()))
                .collect::<Vec<_>>()
        )
    });
    both(&|db| {
        let mut ids = Vec::new();
        db.scan_docs_raw(Some("d03"), Some(("d08", false)), false, &mut |id, _, _| {
            ids.push(id);
            true
        })
        .unwrap();
        format!("{ids:?}")
    });
    both(&|db| {
        let mut ids = Vec::new();
        db.changes(
            &fairdb_changes::SeqVec(vec![0, 0]),
            false,
            fairdb_db::ChangesStyle::AllDocs,
            &mut |_, c| {
                ids.push((c.id, c.revs.len(), c.deleted));
                true
            },
        )
        .unwrap();
        ids.sort();
        format!("{ids:?}")
    });
    both(&|db| format!("{:?}", db.pending_changes(&fairdb_changes::SeqVec(vec![0, 0])).unwrap()));
    both(&|db| format!("{:?}", db.security().unwrap()));
    both(&|db| {
        db.set_revs_limit(77).unwrap();
        format!("{:?}", db.revs_limit().unwrap())
    });
    both(&|db| {
        db.set_att_compression(fairdb_db::AttCompression {
            level: 6,
            types: vec!["text/*".into()],
        });
        db.compact().unwrap();
        let i = db.info().unwrap();
        format!("{} {}", i.doc_count, i.doc_del_count)
    });
    both(&|db| format!("{}", db.space().unwrap().1 > 0));
    both(&|db| {
        let purged = db
            .purge(&[(
                "d00".into(),
                vec![db.get_doc("d00", None).unwrap().rev().unwrap().clone()],
            )])
            .unwrap();
        format!(
            "{purged:?} {} {}",
            db.purge_seq().unwrap(),
            db.purged_infos(0).unwrap().len()
        )
    });
}
