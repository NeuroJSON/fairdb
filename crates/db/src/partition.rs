//! Partitioned databases (CouchDB 3's `PUT /{db}?partitioned=true`, `couch_partition`).
//!
//! In a partitioned database every document id but the reserved ones (`_design/`, `_local/`)
//! is `partition:rest`. The flag is set when the database is made, and kept in `meta`.
//! Because ids sort by their bytes, a partition's documents are one range of ids
//! (`partition:` to `partition;`), as a folder's are: partition queries read that range.
//!
//! Each partition's counts and sizes are kept in the `partitions` table as documents change
//! (`couch_db:get_partition_info/2`): live and deleted documents, and the bytes of their
//! leaves' bodies. `external` counts the live leaves, `active` every leaf stored (a deleted
//! one's too); attachments and array data stored apart are not counted. A partition that
//! has reached `max_partition_size` takes no interactive edit that makes it bigger.

use fairdb_revtree::keytree;
use fairdb_storage::{Reader, Table, Write};

use crate::info::FullDocInfo;
use crate::Error;

/// `meta` key: set (to `[1]`) in a partitioned database.
pub(crate) const PARTITIONED: &[u8] = b"partitioned";

/// Partition name → [`PartitionInfo`] (4 × u64 BE).
pub(crate) const PARTITIONS: Table = Table::new("partitions");

/// The partition of a document id: what comes before its first colon. Reserved ids
/// (`_design/`, `_local/`, any starting with `_`) have none.
pub fn partition_of(id: &str) -> Option<&str> {
    if id.starts_with('_') {
        return None;
    }
    id.split_once(':').map(|(p, _)| p)
}

/// What a partitioned database hashes to place a document in a shard: its partition, so
/// that a partition lives in one shard (`couch_partition:hash/1`); a reserved id whole.
pub fn shard_key(id: &str) -> &str {
    partition_of(id).unwrap_or(id)
}

fn illegal_partition(m: &str) -> Error {
    Error::Other {
        status: 400,
        error: "illegal_partition",
        reason: m.into(),
    }
}

/// `couch_partition:validate_partition/1`.
pub fn validate_partition(p: &str) -> Result<(), Error> {
    if p.is_empty() {
        return Err(illegal_partition("Partition must not be empty"));
    }
    if p.starts_with('_') {
        return Err(illegal_partition("Partition must not start with an underscore"));
    }
    if p.contains(':') {
        return Err(illegal_partition("Partition must not contain a colon"));
    }
    Ok(())
}

/// `couch_partition:validate_docid/1`: an id of a partitioned database (already a valid id).
pub fn validate_partitioned_id(id: &str) -> Result<(), Error> {
    if id.starts_with("_design/") || id.starts_with("_local/") {
        return Ok(());
    }
    match id.split_once(':') {
        None => Err(Error::IllegalDocId("Doc id must be of form partition:id".into())),
        Some((p, rest)) => {
            validate_partition(p)?;
            crate::doc::validate_doc_id(rest)
        }
    }
}

/// The first id of a partition, and the first after it (`couch_partition:start_key/1`,
/// `end_key/1`): `p:` and `p;`.
pub fn id_range(p: &str) -> (String, String) {
    (format!("{p}:"), format!("{p};"))
}

/// A partition's counts and sizes (`GET /{db}/_partition/{p}`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PartitionInfo {
    pub doc_count: u64,
    pub doc_del_count: u64,
    /// Bytes of the live leaves' bodies.
    pub external: u64,
    /// Bytes of every leaf body stored.
    pub active: u64,
}

impl PartitionInfo {
    fn encode(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        for (i, v) in [self.doc_count, self.doc_del_count, self.external, self.active]
            .iter()
            .enumerate()
        {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_be_bytes());
        }
        b
    }

    fn decode(b: &[u8]) -> PartitionInfo {
        let at = |i: usize| {
            b.get(i * 8..i * 8 + 8)
                .and_then(|s| s.try_into().ok())
                .map_or(0, u64::from_be_bytes)
        };
        PartitionInfo {
            doc_count: at(0),
            doc_del_count: at(1),
            external: at(2),
            active: at(3),
        }
    }

    /// The sum of two.
    pub fn plus(self, o: PartitionInfo) -> PartitionInfo {
        PartitionInfo {
            doc_count: self.doc_count + o.doc_count,
            doc_del_count: self.doc_del_count + o.doc_del_count,
            external: self.external + o.external,
            active: self.active + o.active,
        }
    }
}

/// What one document adds to its partition (nothing when it was never stored).
pub(crate) fn share(info: &FullDocInfo) -> PartitionInfo {
    if info.tree.is_empty() {
        return PartitionInfo::default();
    }
    let (external, active) = keytree::fold(&info.tree, (0u64, 0u64), |(e, a), _, _, v, leaf| {
        match (leaf, v.leaf()) {
            (true, Some(l)) => (if l.deleted { e } else { e + l.size }, a + l.size),
            _ => (e, a),
        }
    });
    PartitionInfo {
        doc_count: u64::from(!info.deleted),
        doc_del_count: u64::from(info.deleted),
        external,
        active,
    }
}

/// The changes a batch makes to its partitions, written once at its end.
#[derive(Default)]
pub(crate) struct Deltas(std::collections::BTreeMap<String, [i128; 4]>);

impl Deltas {
    /// A document of partition `p` went from `before` to `after`.
    pub(crate) fn change(&mut self, p: &str, before: PartitionInfo, after: PartitionInfo) {
        let d = self.0.entry(p.to_string()).or_default();
        let diff = |a: u64, b: u64| i128::from(b) - i128::from(a);
        d[0] += diff(before.doc_count, after.doc_count);
        d[1] += diff(before.doc_del_count, after.doc_del_count);
        d[2] += diff(before.external, after.external);
        d[3] += diff(before.active, after.active);
    }

    pub(crate) fn apply(self, w: &mut dyn Write) -> Result<(), Error> {
        for (p, d) in self.0 {
            let now = read(w, &p)?;
            let add = |v: u64, d: i128| u64::try_from((i128::from(v) + d).max(0)).unwrap_or(u64::MAX);
            let next = PartitionInfo {
                doc_count: add(now.doc_count, d[0]),
                doc_del_count: add(now.doc_del_count, d[1]),
                external: add(now.external, d[2]),
                active: add(now.active, d[3]),
            };
            if next == PartitionInfo::default() {
                w.delete(PARTITIONS, p.as_bytes())?;
            } else {
                w.put(PARTITIONS, p.as_bytes(), &next.encode())?;
            }
        }
        Ok(())
    }
}

/// A partition's info in a snapshot.
pub(crate) fn read(r: &(impl Reader + ?Sized), p: &str) -> Result<PartitionInfo, Error> {
    Ok(r.get(PARTITIONS, p.as_bytes())?
        .map(|b| PartitionInfo::decode(&b))
        .unwrap_or_default())
}

/// Every partition's info, summed.
pub(crate) fn total(r: &(impl Reader + ?Sized)) -> Result<PartitionInfo, Error> {
    let mut sum = PartitionInfo::default();
    r.scan(
        PARTITIONS,
        std::ops::Bound::Unbounded,
        std::ops::Bound::Unbounded,
        false,
        &mut |_, v| {
            sum = sum.plus(PartitionInfo::decode(v));
            true
        },
    )?;
    Ok(sum)
}

/// `partition_overflow` for an edit of `id` (`chttpd:error_info/1`).
pub(crate) fn overflow(id: &str) -> Error {
    Error::Other {
        status: 403,
        error: "partition_overflow",
        reason: format!("Partition limit exceeded due to update on '{id}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(partition_of("foo:bar"), Some("foo"));
        assert_eq!(partition_of("foo:bar:baz"), Some("foo"));
        assert_eq!(partition_of("foo"), None);
        assert_eq!(partition_of("_design/x:y"), None);
        assert_eq!(shard_key("foo:1"), "foo");
        assert_eq!(shard_key("_local/a:b"), "_local/a:b");
        assert!(validate_partitioned_id("foo:1").is_ok());
        assert!(validate_partitioned_id("_design/x").is_ok());
        assert!(validate_partitioned_id("_local/x").is_ok());
        let msg = |id: &str| validate_partitioned_id(id).unwrap_err().to_string();
        assert!(msg("nopartition").contains("Doc id must be of form partition:id"));
        assert!(msg("bad:").contains("Document id must not be empty"));
        assert!(msg(":x").contains("Partition must not be empty"));
        assert!(msg("p:_x").contains("Only reserved document ids"));
        assert!(validate_partition("_p").unwrap_err().to_string().contains("underscore"));
        assert!(validate_partition("a:b").unwrap_err().to_string().contains("colon"));
        assert_eq!(id_range("foo"), ("foo:".to_string(), "foo;".to_string()));
    }

    #[test]
    fn infos() {
        let a = PartitionInfo {
            doc_count: 1,
            doc_del_count: 2,
            external: 3,
            active: u64::MAX,
        };
        assert_eq!(PartitionInfo::decode(&a.encode()), a);
        assert_eq!(PartitionInfo::decode(&[]), PartitionInfo::default());
    }
}
