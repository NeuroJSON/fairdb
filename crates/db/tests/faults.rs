//! A failing disk (lounge_storage::faults): writes, syncs and reads that fail return errors,
//! never panic; acknowledged writes stay; and once the disk works again the database takes
//! writes again by itself (redb refuses them after an I/O error until the file is opened
//! again, which the database does). One test: the fault rules are process-wide.

use lounge_db::{Database, Doc, Error, OpenOptions, UpdateOptions};
use lounge_storage::faults::{self, Op};

/// A document; `size` bytes of noise in it (noise: compressed, it stays that large, and over
/// 4000 bytes it goes to the value log).
fn doc(id: &str, size: usize) -> Doc {
    let mut x = id.bytes().fold(0x9E37_79B9_7F4A_7C15u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01B3)
    });
    let noise: String = (0..size)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (b'a' + (x % 26) as u8) as char
        })
        .collect();
    Doc::from_json(serde_json::json!({"_id": id, "noise": noise}).into()).unwrap()
}

fn put(db: &Database, id: &str, size: usize) -> Result<(), Error> {
    db.update_docs(vec![doc(id, size)], UpdateOptions::default())?
        .remove(0)
        .map(|_| ())
}

fn has(db: &Database, id: &str) -> bool {
    match db.open_doc(id, &OpenOptions::default()) {
        Ok(_) => true,
        Err(Error::NotFound(_)) => false,
        Err(e) => panic!("{id}: {e:?}"),
    }
}

fn storage_error<T: std::fmt::Debug>(r: Result<T, Error>, what: &str) {
    match r {
        Err(Error::Storage(_)) => {}
        other => panic!("{what}: expected a storage error, got {other:?}"),
    }
}

#[test]
fn a_failing_disk() {
    let dir = std::env::temp_dir().join(format!("lounge-faults-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("f.redb");
    let db = Database::open("f", &path).unwrap();
    let mut acked = Vec::new();
    for i in 0..5 {
        put(&db, &format!("before{i}"), 100).unwrap();
        acked.push(format!("before{i}"));
    }
    // each kind of failure: the write in progress fails, the next one (disk working) succeeds
    for (name, file, op, size) in [
        ("btree-write", "f.redb", Op::Write, 100),
        ("btree-sync", "f.redb", Op::Sync, 100),
        ("log-write", "f.redb.log", Op::Write, 20_000),
        ("log-sync", "f.redb.log", Op::Sync, 20_000),
    ] {
        faults::fail(file, &[op], 0, u64::MAX);
        storage_error(put(&db, &format!("{name}-failed"), size), name);
        // reads meanwhile: an answer or an error, no panic
        let _ = db.open_doc("before0", &OpenOptions::default());
        faults::clear();
        put(&db, &format!("{name}-after"), size).unwrap_or_else(|e| panic!("{name} after: {e:?}"));
        acked.push(format!("{name}-after"));
        for id in &acked {
            assert!(has(&db, id), "{name}: {id} lost");
        }
    }
    // a compaction that cannot write: an error, and the database as it was
    for round in 0..5 {
        for i in 0..4 {
            let id = format!("churn{i}");
            let mut d = doc(&id, 6000 + round);
            if round > 0 {
                let rev = db.open_doc(&id, &OpenOptions::default()).unwrap()["_rev"].clone();
                d = Doc::from_json(serde_json::json!({"_id": id, "_rev": rev.as_str().unwrap(), "n": round}).into())
                    .unwrap();
            }
            db.update_docs(vec![d], UpdateOptions::default())
                .unwrap()
                .remove(0)
                .unwrap();
        }
    }
    acked.extend((0..4).map(|i| format!("churn{i}")));
    faults::fail("f.redb", &[Op::Write, Op::Sync, Op::SetLen], 0, u64::MAX);
    assert!(db.compact().is_err(), "a compaction on a full disk");
    faults::clear();
    put(&db, "after-compaction", 100).unwrap();
    acked.push("after-compaction".into());
    db.compact().unwrap();
    for id in &acked {
        assert!(has(&db, id), "after compaction: {id} lost");
    }
    // a failed write, then reads failing too: opening it again fails, and the database then
    // refuses reads, rather than answering from nothing, until it can open the file
    faults::fail("f.redb", &[Op::Write], 0, u64::MAX);
    storage_error(put(&db, "breaks-it", 100), "break");
    faults::fail("f.redb", &[Op::Read], 0, u64::MAX);
    storage_error(put(&db, "cannot-reopen", 100), "a write while it cannot be opened");
    storage_error(
        db.open_doc("before0", &OpenOptions::default()),
        "read while it cannot be opened",
    );
    storage_error(db.info(), "info while it cannot be opened");
    faults::clear();
    assert!(has(&db, "before0"));
    put(&db, "back", 100).unwrap();
    acked.push("back".into());
    // opened afresh: everything acknowledged is there
    drop(db);
    faults::fail("f.redb", &[Op::Read], 0, u64::MAX);
    assert!(Database::open("f", &path).is_err(), "opening with failing reads");
    faults::clear();
    let db = Database::open("f", &path).unwrap();
    for id in &acked {
        assert!(has(&db, id), "reopened: {id} lost");
    }
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}
