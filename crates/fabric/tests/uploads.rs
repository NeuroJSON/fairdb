//! Attachments stored as they come in every copy of a shard, on this node and another
//! (through the loopback): the same bytes everywhere, whatever becomes of a copy meanwhile.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use fairdb_db::upload::{Upload, Uploaded};
use fairdb_db::{AttCompression, Database, Doc, Error, NoValidation, UpdateOptions};
use fairdb_fabric::sync::sync;
use fairdb_fabric::{Db, Loopback, Remote, Rpc, Shard};
use fairdb_jvalue::JValue;

const MB: usize = 1 << 20;

fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed * 2 + 1;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 56) as u8
        })
        .collect()
}

/// The other node, which can be away; counts the calls with chunks.
#[derive(Default)]
struct Net {
    there: Loopback,
    away: AtomicBool,
    chunks: AtomicUsize,
    biggest: AtomicUsize,
}

impl Rpc for Net {
    fn call(&self, op: &str, args: JValue) -> Result<JValue, Error> {
        if self.away.load(Ordering::SeqCst) {
            return Err(Error::Unavailable("away".into()));
        }
        if op == "upload_chunks" {
            self.chunks.fetch_add(1, Ordering::SeqCst);
        }
        let size = fairdb_fabric::wire::encode(&args)?.len();
        self.biggest.fetch_max(size, Ordering::SeqCst);
        self.there.call(op, args)
    }
}

/// One shard: a copy here, one there.
struct Two {
    db: Db,
    net: Arc<Net>,
    here: Arc<Database>,
    there: Arc<Database>,
}

impl Two {
    fn new() -> Two {
        let (here, there) = (Database::in_memory("t").unwrap(), Database::in_memory("t").unwrap());
        let (here, there) = (Arc::new(here), Arc::new(there));
        let net = Arc::new(Net::default());
        let range = fairdb_fabric::range_name(fairdb_fabric::ranges(1)[0]);
        net.there.hold("t", &range, there.clone());
        let remote = Shard::Remote(Remote {
            db: "t".into(),
            range,
            node: "n2".into(),
            rpc: net.clone(),
        });
        let db = Db::with_copies("t", vec![vec![Shard::Local(here.clone()), remote]]).unwrap();
        Two { db, net, here, there }
    }

    fn upload(&self, id: &str, ct: &str) -> Upload {
        Upload::new(self.db.upload_to(id), "f", ct, false, &AttCompression::default())
    }

    fn put(&self, id: &str, up: &Uploaded) -> Result<(), Error> {
        let doc = Doc {
            id: id.into(),
            atts: vec![up.att()],
            ..Default::default()
        };
        let r = self
            .db
            .update_docs(vec![doc], UpdateOptions::default())
            .unwrap()
            .remove(0);
        r.map(|_| up.used())
    }

    fn copies(&self) -> [Shard; 2] {
        [Shard::Local(self.here.clone()), Shard::Local(self.there.clone())]
    }
}

fn data(d: &Database, id: &str) -> Vec<u8> {
    let a = d.attachment(id, None, "f").unwrap();
    d.attachment_data(&a, None).unwrap()
}

fn settled(d: &Database) {
    for _ in 0..500 {
        if !d.in_use() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("an upload is held for ever");
}

#[test]
fn each_copy_has_the_same() {
    let t = Two::new();
    let mut text = b"some words, ".repeat(MB);
    text.extend(noise(5, 9 * MB));
    for (id, ct) in [("bin", "application/octet-stream"), ("text", "text/plain")] {
        let mut up = t.upload(id, ct);
        for piece in text.chunks(3 * MB) {
            up.write(piece).unwrap();
            // compaction on either side leaves an upload alone
            t.here.compact().unwrap();
            t.there.compact().unwrap();
        }
        let up = up.finish().unwrap();
        t.there.compact().unwrap();
        t.put(id, &up).unwrap();
        drop(up);
        let (a, b) = (
            t.here.attachment(id, None, "f").unwrap(),
            t.there.attachment(id, None, "f").unwrap(),
        );
        assert_eq!(a, b);
        assert_eq!(a.gzip, ct == "text/plain");
        assert!(data(&t.here, id) == text && data(&t.there, id) == text);
        assert_eq!(
            t.here.get_doc(id, None).unwrap().rev(),
            t.there.get_doc(id, None).unwrap().rev()
        );
    }
    let biggest = t.net.biggest.load(Ordering::SeqCst);
    assert!(biggest < 5 * MB, "a call of {biggest} bytes");
    // nothing is held any more, and nothing of it is waste
    for d in [&t.here, &t.there] {
        settled(d);
        d.compact().unwrap();
        assert!(data(d, "bin") == text);
    }
}

#[test]
fn a_copy_that_goes_away_catches_up() {
    let t = Two::new();
    let bytes = noise(7, 13 * MB);
    let mut up = t.upload("d", "application/octet-stream");
    up.write(&bytes[..6 * MB]).unwrap();
    t.net.away.store(true, Ordering::SeqCst);
    up.write(&bytes[6 * MB..]).unwrap();
    let up = up.finish().unwrap();
    // back before the document is written: it has only a part, and does not take a document
    // whose data it lacks
    t.net.away.store(false, Ordering::SeqCst);
    t.put("d", &up).unwrap();
    drop(up);
    assert!(data(&t.here, "d") == bytes);
    assert!(matches!(t.there.get_doc("d", None), Err(Error::NotFound(_))));
    // internal replication brings it, a piece at a time
    settled(&t.there);
    t.net.biggest.store(0, Ordering::SeqCst);
    let range = t.db.shard("d").copies();
    let done = sync(&range[0], &range[1], 0).unwrap();
    assert_eq!(done.sent, 1);
    assert!(data(&t.there, "d") == bytes);
    assert_eq!(
        t.here.attachment("d", None, "f").unwrap(),
        t.there.attachment("d", None, "f").unwrap()
    );
    let biggest = t.net.biggest.load(Ordering::SeqCst);
    assert!(biggest < 5 * MB, "a call of {biggest} bytes");
    // another document with the same data: it is there, and is not sent again
    let calls = t.net.chunks.load(Ordering::SeqCst);
    let mut second = t.here.get_doc("d", None).unwrap();
    second.id = "e".into();
    second.revs = Default::default();
    t.here
        .update_docs(vec![second], UpdateOptions::default())
        .unwrap()
        .remove(0)
        .unwrap();
    assert_eq!(sync(&range[0], &range[1], done.seq).unwrap().sent, 1);
    assert!(data(&t.there, "e") == bytes);
    assert_eq!(t.net.chunks.load(Ordering::SeqCst), calls);
    settled(&t.there);
    t.there.compact().unwrap();
    assert!(data(&t.there, "d") == bytes);
}

#[test]
fn no_copy_no_upload() {
    let t = Two::new();
    // only the other node
    let there = || vec![t.db.shard("d").copies()[1].upload()];
    let bytes = noise(9, 9 * MB);
    let mut up = Upload::new(there(), "f", "a/b", false, &AttCompression::default());
    up.write(&bytes[..5 * MB]).unwrap();
    t.net.away.store(true, Ordering::SeqCst);
    assert!(matches!(up.write(&bytes[..5 * MB]), Err(Error::Unavailable(_))));
    drop(up);
    t.net.away.store(false, Ordering::SeqCst);
    // an upload the other node does not know (it was restarted) does not go on there
    let blob = fairdb_blobstore::BlobId([1; 32]);
    assert!(matches!(
        t.there.upload_chunks("unknown", false, &[]),
        Err(Error::Unavailable(_))
    ));
    assert!(matches!(
        t.there.upload_finish("unknown", &blob, 5, &[[1; 32]]),
        Err(Error::Unavailable(_))
    ));
}

/// A document whose data is not here is refused alone: not with it the others of its batch.
#[test]
fn a_document_without_its_data_is_refused_alone() {
    let t = Two::new();
    let mut up = Upload::new(
        vec![t.copies()[1].upload()],
        "f",
        "a/b",
        false,
        &AttCompression::default(),
    );
    up.write(&noise(3, 2 * MB)).unwrap();
    let up = up.finish().unwrap();
    let with = Doc {
        id: "with".into(),
        atts: vec![up.att()],
        ..Default::default()
    };
    let plain = Doc {
        id: "plain".into(),
        ..Default::default()
    };
    let docs = vec![with, plain];
    let r = t.here.update_docs(docs.clone(), UpdateOptions::default()).unwrap();
    assert!(matches!(r[0], Err(Error::Unavailable(_))), "{r:?}");
    assert!(r[1].is_ok(), "{r:?}");
    // so with replicated ones
    let docs = docs
        .into_iter()
        .map(|mut d| {
            d.revs = fairdb_db::Revs {
                start: 1,
                ids: vec![fairdb_revtree::RevId::from_bytes(&[7; 16])],
            };
            d.id.push('2');
            d
        })
        .collect();
    let opts = UpdateOptions {
        new_edits: false,
        ..Default::default()
    };
    let r = t.here.update_docs_with(docs, opts, &NoValidation).unwrap();
    assert!(matches!(r[0], Err(Error::Unavailable(_))), "{r:?}");
    assert!(r[1].is_ok(), "{r:?}");
}
