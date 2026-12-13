//! A view index whose file cannot be written (fairdb_storage::faults): the query fails, and
//! once the disk works again the index is opened again and brought up to date by itself.
//! A test binary of its own: the fault rules are process-wide.

use fairdb_db::{Database, Doc, UpdateOptions};
use fairdb_storage::faults::{self, Op};
use fairdb_views::{result_json, ViewIndex, ViewQuery};
use serde_json::json;

#[test]
fn an_index_on_a_failing_disk() {
    let dir = std::env::temp_dir().join(format!("fairdb-vfaults-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Database::open("v", dir.join("v.redb")).unwrap();
    let put = |id: &str| {
        let d = Doc::from_json(json!({"_id": id}).into()).unwrap();
        db.update_docs(vec![d], UpdateOptions::default())
            .unwrap()
            .remove(0)
            .unwrap();
    };
    let d = json!({"_id": "_design/t", "views": {"all": {"map": "function(d) { emit(d._id, null); }"}}});
    let ix = ViewIndex::from_ddoc("_design/t", JValueObject::from(d).as_object().unwrap())
        .unwrap()
        .unwrap();
    let q = ViewQuery {
        reduce: Some(false),
        ..Default::default()
    };
    let total = |ix: &ViewIndex| -> Result<serde_json::Value, String> {
        let r = ix.query(&db, "all", &q).map_err(|e| format!("{e:?}"))?;
        Ok(serde_json::Value::from(&result_json(&r, false))["total_rows"].clone())
    };
    put("a");
    assert_eq!(total(&ix).unwrap(), 1);
    // the index's own file (in .v_design/) fails; the database's does not
    faults::fail("_design", &[Op::Write, Op::Sync], 0, u64::MAX);
    put("b");
    assert!(total(&ix).is_err(), "a query whose index cannot be written");
    faults::clear();
    put("c");
    assert_eq!(total(&ix).unwrap(), 3);
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

type JValueObject = fairdb_jvalue::JValue;
