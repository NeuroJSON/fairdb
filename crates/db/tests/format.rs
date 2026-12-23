//! The file's layout version: written on a new file, kept on an older one, and a newer one
//! refused (no document read or written).

use fairdb_db::{Database, Error, FORMAT_VERSION};
use fairdb_storage::{Reader, Table};

const META: Table = Table::new("meta");

fn path(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fairdb-format-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    let _ = std::fs::remove_file(&p);
    p
}

fn stored(db: &Database) -> Option<Vec<u8>> {
    db.read_txn().unwrap().get(META, b"format").unwrap()
}

#[test]
fn a_new_file_has_the_version() {
    let db = Database::in_memory("f").unwrap();
    assert_eq!(stored(&db), Some(FORMAT_VERSION.to_be_bytes().to_vec()));
}

#[test]
fn a_file_without_it_gets_it() {
    let p = path("older.redb");
    {
        let db = Database::open("f", &p).unwrap();
        let mut w = db.write_txn().unwrap();
        w.delete(META, b"format").unwrap();
        w.commit().unwrap();
        assert_eq!(stored(&db), None);
    }
    let db = Database::open("f", &p).unwrap();
    assert_eq!(stored(&db), Some(FORMAT_VERSION.to_be_bytes().to_vec()));
}

#[test]
fn a_newer_file_is_refused() {
    let p = path("newer.redb");
    {
        let db = Database::open("f", &p).unwrap();
        let mut w = db.write_txn().unwrap();
        w.put(META, b"format", &(FORMAT_VERSION + 1).to_be_bytes()).unwrap();
        w.commit().unwrap();
    }
    // twice: the first refusal leaves the version as it was
    for _ in 0..2 {
        match Database::open("f", &p) {
            Err(Error::Other {
                status: 500,
                error,
                reason,
            }) => {
                assert_eq!(error, "unsupported_format");
                assert!(reason.contains("upgrade FairDB"), "{reason}");
            }
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("opened a newer file"),
        }
    }
}
