//! Concurrent updates grouped into shared commits.

use std::sync::atomic::{AtomicUsize, Ordering};

use fairdb_db::{Database, Doc, Error, UpdateOptions, Validator};

fn doc(v: serde_json::Value) -> Doc {
    Doc::from_json(v.into()).unwrap()
}

const THREADS: usize = 16;
const NEW: usize = 200;
const BUMPS: usize = 20;

#[test]
fn concurrent_updates_all_apply_and_persist() {
    let dir = std::env::temp_dir().join(format!("fairdb-batch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("b.redb");
    {
        let db = Database::open("b", &path).unwrap();
        db.update_docs(
            vec![doc(serde_json::json!({"_id": "c", "n": 0}))],
            UpdateOptions::default(),
        )
        .unwrap()[0]
            .as_ref()
            .unwrap();
        let conflicts = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for t in 0..THREADS {
                let (db, conflicts) = (&db, &conflicts);
                s.spawn(move || {
                    for i in 0..NEW {
                        let r = db
                            .update_docs(
                                vec![doc(serde_json::json!({"_id": format!("t{t:02}-{i:04}")}))],
                                Default::default(),
                            )
                            .unwrap();
                        r[0].as_ref().unwrap();
                        // every few documents, one edit of the shared one, retried on conflict
                        if i % (NEW / BUMPS) == 0 {
                            loop {
                                let cur = db.open_doc("c", &Default::default()).unwrap();
                                let r = db
                                    .update_docs(
                                        vec![Doc::from_json(fairdb_jvalue::JValue::Object(cur)).unwrap()],
                                        Default::default(),
                                    )
                                    .unwrap();
                                match &r[0] {
                                    Ok(_) => break,
                                    Err(Error::Conflict) => {
                                        conflicts.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Err(e) => panic!("{e}"),
                                }
                            }
                        }
                    }
                });
            }
        });
        check(&db);
    }
    // and all of it durable
    let db = Database::open("b", &path).unwrap();
    check(&db);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

fn check(db: &Database) {
    let info = db.info().unwrap();
    assert_eq!(info.doc_count, (THREADS * NEW + 1) as u64);
    assert_eq!(info.update_seq, (1 + THREADS * NEW + THREADS * BUMPS) as u64);
    let c = db.doc_info("c").unwrap().unwrap();
    assert_eq!(c.winner().unwrap().0.pos, (1 + THREADS * BUMPS) as u64);
    assert_eq!(c.leaves().len(), 1);
}

struct Reject;

impl Validator for Reject {
    fn validate(&self, _: &Doc, _: Option<&Doc>) -> Result<(), Error> {
        Err(Error::Forbidden("no".into()))
    }
}

struct Panic;

impl Validator for Panic {
    fn validate(&self, _: &Doc, _: Option<&Doc>) -> Result<(), Error> {
        panic!("validator")
    }
}

#[test]
fn a_rejected_document_does_not_fail_the_others_in_its_batch() {
    let db = Database::in_memory("b").unwrap();
    std::thread::scope(|s| {
        for t in 0..THREADS {
            let db = &db;
            s.spawn(move || {
                for i in 0..50 {
                    let d = vec![doc(serde_json::json!({"_id": format!("t{t:02}-{i:04}")}))];
                    let r = if t % 2 == 0 {
                        db.update_docs_with(d, Default::default(), &Reject).unwrap()
                    } else {
                        db.update_docs(d, Default::default()).unwrap()
                    };
                    assert_eq!(r[0].is_ok(), t % 2 == 1);
                }
            });
        }
    });
    assert_eq!(db.info().unwrap().doc_count, (THREADS / 2 * 50) as u64);
}

#[test]
fn an_update_that_panics_writes_nothing_and_the_next_works() {
    let db = Database::in_memory("b").unwrap();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        db.update_docs_with(vec![doc(serde_json::json!({"_id": "p"}))], Default::default(), &Panic)
    }));
    assert!(r.is_err());
    db.update_docs(vec![doc(serde_json::json!({"_id": "q"}))], Default::default())
        .unwrap()[0]
        .as_ref()
        .unwrap();
    assert!(db.doc_info("p").unwrap().is_none());
    assert_eq!(db.info().unwrap().doc_count, 1);
}

/// A large batch, encoded on several threads, stores what its documents stored one at a time
/// do: revision ids, bodies (small, compressed, with array data apart, with an attachment),
/// and an error only for the documents that have one.
#[test]
fn a_large_batch_is_as_single_writes() {
    let make = |i: usize, rev: Option<&String>| {
        let mut v = serde_json::json!({"_id": format!("d{i:04}"), "n": i, "x": [1.5, null, {"y": "z"}]});
        match i % 7 {
            1 => v["long"] = "lorem ipsum ".repeat(300 + i).into(),
            2 => {
                v["_attachments"] =
                    serde_json::json!({"a.txt": {"content_type": "text/plain", "data": "aGVsbG8gd29ybGQ="}});
            }
            3 => {
                v["a"] = serde_json::json!({"_ArrayType_": "uint8", "_ArraySize_": [600],
                    "_ArrayZipData_": "QUJD".repeat(200)});
            }
            4 if rev.is_some() => v["_deleted"] = true.into(),
            _ => {}
        }
        if let Some(r) = rev {
            v["_rev"] = r.as_str().into();
            v["again"] = true.into();
        }
        // of the second round only: a revision that is not there
        if rev.is_some() && i.is_multiple_of(50) {
            v["_rev"] = "1-00000000000000000000000000000000".into();
        }
        doc(v)
    };
    let (many, one) = (Database::in_memory("m").unwrap(), Database::in_memory("o").unwrap());
    let n = 500;
    let mut revs: Vec<String> = Vec::new();
    for round in 0..2 {
        let rev = |i: usize| (round > 0).then(|| &revs[i]);
        let a = many
            .update_docs((0..n).map(|i| make(i, rev(i))).collect(), Default::default())
            .unwrap();
        let b: Vec<_> = (0..n)
            .map(|i| {
                one.update_docs(vec![make(i, rev(i))], Default::default())
                    .unwrap()
                    .remove(0)
            })
            .collect();
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        for (i, r) in a.iter().enumerate() {
            assert_eq!(r.is_err(), round > 0 && i.is_multiple_of(50), "{i}: {r:?}");
        }
        for i in (0..n).filter(|i| round == 0 || i % 7 != 4 || i.is_multiple_of(50)) {
            let id = format!("d{i:04}");
            let (x, y) = (many.get_doc(&id, None).unwrap(), one.get_doc(&id, None).unwrap());
            assert_eq!((&x.body, &x.revs, &x.atts), (&y.body, &y.revs, &y.atts));
            assert_eq!(x.body.get("n"), Some(&serde_json::json!(i).into()));
        }
        if round == 0 {
            revs = a.into_iter().map(|r| r.unwrap().to_string()).collect();
        }
    }
    // as replicated: the same documents, with their revisions
    let copy = Database::in_memory("c").unwrap();
    let opts = UpdateOptions {
        new_edits: false,
        ..Default::default()
    };
    let docs: Vec<Doc> = (0..n).filter(|i| i % 7 == 1).map(|i| make(i, Some(&revs[i]))).collect();
    let kept: Vec<_> = copy.update_docs(docs.clone(), opts).unwrap();
    assert!(kept.iter().all(Result::is_ok));
    for d in docs {
        assert_eq!(copy.get_doc(&d.id, None).unwrap().body, d.body);
    }
}
