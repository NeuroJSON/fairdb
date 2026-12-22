//! Partitioned databases: the flag, each partition's counts and sizes as documents change,
//! and `max_partition_size`.

use fairdb_db::{Database, Doc, Error, PartitionInfo, UpdateOptions};
use fairdb_jvalue::JValue;
use fairdb_revtree::Rev;

fn doc(t: &str) -> Doc {
    Doc::from_json(serde_json::from_str::<serde_json::Value>(t).unwrap().into()).unwrap()
}

fn write(db: &Database, t: &str, max: u64) -> Result<Rev, Error> {
    let opts = UpdateOptions {
        max_partition_size: max,
        ..Default::default()
    };
    db.update_docs(vec![doc(t)], opts).unwrap().remove(0)
}

fn put(db: &Database, t: &str) -> Rev {
    write(db, t, 0).unwrap()
}

fn partitioned() -> Database {
    let db = Database::in_memory("p").unwrap();
    assert!(!db.is_partitioned().unwrap());
    db.set_partitioned().unwrap();
    assert!(db.is_partitioned().unwrap());
    db
}

#[test]
fn only_an_empty_database_is_partitioned() {
    let db = Database::in_memory("x").unwrap();
    put(&db, r#"{"_id":"a"}"#);
    assert!(db.set_partitioned().is_err());
    assert!(!db.is_partitioned().unwrap());
}

#[test]
fn counts_and_sizes_follow_the_documents() {
    let db = partitioned();
    assert_eq!(db.partition_info("foo").unwrap(), PartitionInfo::default());
    let r1 = put(&db, r#"{"_id":"foo:a","v":""}"#);
    let one = db.partition_info("foo").unwrap();
    assert_eq!((one.doc_count, one.doc_del_count), (1, 0));
    assert!(one.external > 0 && one.active >= one.external);
    // a bigger revision: bigger
    let r2 = put(
        &db,
        &format!(r#"{{"_id":"foo:a","_rev":"{r1}","v":"{}"}}"#, "x".repeat(100)),
    );
    let two = db.partition_info("foo").unwrap();
    assert!(two.external > one.external);
    // another partition and design documents leave it alone
    put(&db, r#"{"_id":"bar:a","v":1}"#);
    put(&db, r#"{"_id":"_design/d","v":1}"#);
    assert_eq!(db.partition_info("foo").unwrap(), two);
    assert_eq!(db.partitions_total().unwrap().doc_count, 2);
    // deleted: counted as deleted, its body no longer external
    put(&db, &format!(r#"{{"_id":"foo:a","_rev":"{r2}","_deleted":true}}"#));
    let gone = db.partition_info("foo").unwrap();
    assert_eq!((gone.doc_count, gone.doc_del_count), (0, 1));
    assert!(gone.external < two.external);
    // purged: nothing left of it
    let del = db.doc_info("foo:a").unwrap().unwrap().winner().unwrap().0;
    db.purge(&[("foo:a".into(), vec![del])]).unwrap();
    assert_eq!(db.partition_info("foo").unwrap(), PartitionInfo::default());
    assert_eq!(db.partitions_total().unwrap().doc_count, 1);
}

#[test]
fn full_partitions_take_no_growing_edit() {
    let db = partitioned();
    let big = "x".repeat(200);
    let r = put(&db, &format!(r#"{{"_id":"foo:a","v":"{big}"}}"#));
    let max = db.partition_info("foo").unwrap().external;
    // full: a new document is refused, as is an edit that grows one
    let e = write(&db, r#"{"_id":"foo:b"}"#, max).unwrap_err();
    assert!(e.to_string().contains("partition_overflow"), "{e}");
    let grow = format!(r#"{{"_id":"foo:a","_rev":"{r}","v":"{big}{big}"}}"#);
    assert!(write(&db, &grow, max).is_err());
    assert!(db.doc_info("foo:b").unwrap().is_none());
    // other partitions and design documents are not full
    write(&db, r#"{"_id":"bar:b"}"#, max).unwrap();
    write(&db, r#"{"_id":"_design/x"}"#, max).unwrap();
    // an edit that shrinks it, and a deletion, are taken
    let r = write(&db, &format!(r#"{{"_id":"foo:a","_rev":"{r}","v":""}}"#), max).unwrap();
    write(&db, r#"{"_id":"foo:c"}"#, max).unwrap();
    // replicated edits are never refused
    let full = db.partition_info("foo").unwrap().external;
    let opts = UpdateOptions {
        new_edits: false,
        max_partition_size: full,
        ..Default::default()
    };
    let replicated = doc(r#"{"_id":"foo:d","_rev":"1-23202479633c2b380f79507a776743d5","v":"stuff"}"#);
    assert!(db.update_docs(vec![replicated], opts).unwrap()[0].is_ok());
    let del = format!(r#"{{"_id":"foo:a","_rev":"{r}","_deleted":true}}"#);
    write(&db, &del, 1).unwrap();
    assert_eq!(db.partition_info("foo").unwrap().doc_count, 2);
    let _ = JValue::Null;
}
