//! fairdb-fabric: a database of `q` shards, as CouchDB's `mem3` splits one and `fabric`
//! answers for it (docs/clustering.md, step 1: every shard on this node).
//!
//! A document belongs to the shard whose range of the 32-bit hash space holds `crc32(id)`
//! (`mem3_hash:crc32/1`, `mem3_util:make_key_ranges/1`); `_local` documents too. Each shard is
//! an ordinary [`Database`]. [`Db`] has the methods of a database, and:
//! - sends a document's reads and writes to its shard (a batch is split, the answers put back
//!   in order);
//! - merges what spans shards: `_all_docs` and `_local_docs` in id order (skip and limit
//!   after the merge), counts and sizes summed, `_changes` shard after shard with a
//!   [`SeqVec`] to resume from;
//! - writes database settings (security, revs_limit, attachment compression) to every shard.
//!
//! With one shard it adds nothing: every call goes to that database as it is.
//!
//! A shard may be on another node ([`remote`]): it is called through an [`remote::Rpc`] with
//! the same operations.

pub mod copies;
pub mod remote;
pub mod sync;
pub mod wire;

use std::cmp::Ordering;

use fairdb_changes::SeqVec;
use fairdb_db::{
    AllDocs, AllDocsQuery, AttCompression, Change, ChangesStyle, Database, DbInfo, Doc, DocRow, Error, OpenOptions,
    OpenRevs, PurgeInfo, RevsDiff, StoredAtt, UpdateOptions, Validator,
};
use fairdb_jvalue::{JValue, Object};
use fairdb_revtree::Rev;

pub use copies::Range;
pub use fairdb_db::fan::{self, Cost};
pub use remote::{Loopback, Remote, Rpc, Shard};

/// Where a document id falls in the hash space: `crc32` of the id (`mem3_hash:crc32/1`), or
/// in a partitioned database of its partition (`couch_partition:hash/1`), so that a
/// partition is in one shard.
pub fn hash_of(id: &str, partitioned: bool) -> u32 {
    let key = if partitioned {
        fairdb_db::partition::shard_key(id)
    } else {
        id
    };
    crc32fast::hash(key.as_bytes())
}

/// The hash ranges of `q` shards, `[lo, hi]` inclusive, as `mem3_util:make_key_ranges/1`
/// makes them: equal widths, the last one ending at `ffffffff`.
pub fn ranges(q: usize) -> Vec<(u32, u32)> {
    let q = q.max(1) as u64;
    let width = (1u64 << 32) / q;
    (0..q)
        .map(|i| {
            let lo = i * width;
            let hi = if i + 1 == q { u32::MAX as u64 } else { lo + width - 1 };
            (lo as u32, hi as u32)
        })
        .collect()
}

/// Whether ranges (in order) cover the hash space once, end to end.
pub fn covers(ranges: &[(u32, u32)]) -> bool {
    let mut next = 0u64;
    for &(lo, hi) in ranges {
        if u64::from(lo) != next || hi < lo {
            return false;
        }
        next = u64::from(hi) + 1;
    }
    next == 1 << 32
}

/// A range's name back as its bounds: `00000000-7fffffff`.
pub fn parse_range(name: &str) -> Option<(u32, u32)> {
    let (lo, hi) = name.split_once('-')?;
    if lo.len() != 8 || hi.len() != 8 {
        return None;
    }
    Some((u32::from_str_radix(lo, 16).ok()?, u32::from_str_radix(hi, 16).ok()?))
}

/// The range a database's shard covers, as CouchDB names shard directories:
/// `00000000-7fffffff`.
pub fn range_name((lo, hi): (u32, u32)) -> String {
    format!("{lo:08x}-{hi:08x}")
}

/// A database of one or more shards.
pub struct Db {
    name: String,
    /// The ranges, each with its copies.
    shards: Vec<Range>,
    ranges: Vec<(u32, u32)>,
    /// Partitioned (`?partitioned=true`): documents are placed by their partition.
    partitioned: bool,
}

fn invalid(m: &str) -> Error {
    Error::BadRequest(m.into())
}

impl Db {
    /// A database of one shard.
    pub fn single(db: Database) -> Db {
        let partitioned = db.is_partitioned().unwrap_or(false);
        Db {
            name: db.name().to_string(),
            shards: vec![Range::one(Shard::from(db))],
            ranges: ranges(1),
            partitioned,
        }
    }

    /// A database of the given shards, in range order ([`ranges`] of their number).
    pub fn sharded(name: &str, shards: Vec<Database>) -> Result<Db, Error> {
        Db::with_shards(name, shards.into_iter().map(Shard::from).collect())
    }

    /// A database of the given shards (here or on other nodes), in range order.
    pub fn with_shards(name: &str, shards: Vec<Shard>) -> Result<Db, Error> {
        Db::with_copies(name, shards.into_iter().map(|s| vec![s]).collect())
    }

    /// A database of ranges in range order, each with its copies.
    pub fn with_copies(name: &str, copies: Vec<Vec<Shard>>) -> Result<Db, Error> {
        if copies.iter().any(Vec::is_empty) {
            return Err(invalid("a range needs at least one copy"));
        }
        let shards: Vec<Range> = copies.into_iter().map(Range::new).collect();
        if shards.is_empty() {
            return Err(invalid("a database needs at least one shard"));
        }
        Ok(Db {
            name: name.into(),
            ranges: ranges(shards.len()),
            shards,
            partitioned: false,
        }
        .detect_partitioned())
    }

    /// A database of these ranges (sorted, covering the hash space), each with its copies on
    /// the nodes named, tagged by them in feed sequences ([`copies::Range::with_nodes`]).
    pub fn with_layout(
        name: &str,
        ranges: Vec<(u32, u32)>,
        copies: Vec<(Vec<Shard>, Vec<String>)>,
    ) -> Result<Db, Error> {
        if copies.iter().any(|(c, _)| c.is_empty()) {
            return Err(invalid("a range needs at least one copy"));
        }
        if copies.is_empty() || ranges.len() != copies.len() || !covers(&ranges) {
            return Err(invalid("ranges that do not cover the hash space once"));
        }
        let shards = copies
            .into_iter()
            .map(|(c, nodes)| copies::Range::with_nodes(c, &nodes))
            .collect();
        Ok(Db {
            name: name.into(),
            ranges,
            shards,
            partitioned: false,
        }
        .detect_partitioned())
    }

    /// `q` shards in memory (tests).
    pub fn in_memory(name: &str, q: usize) -> Result<Db, Error> {
        let shards = (0..q.max(1))
            .map(|_| Database::in_memory(name))
            .collect::<Result<Vec<_>, _>>()?;
        Db::sharded(name, shards)
    }

    /// The flag as the shards here hold it (a database of copies only elsewhere asks the
    /// first range).
    fn detect_partitioned(mut self) -> Db {
        let flag = match self.local_shards().next() {
            Some(d) => d.is_partitioned().unwrap_or(false),
            None => self.shards[0].is_partitioned().unwrap_or(false),
        };
        self.partitioned = flag;
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Reads the flag from the shards again (after they were made partitioned one by one).
    pub fn refresh_partitioned(&mut self) {
        let db = std::mem::replace(
            self,
            Db {
                name: String::new(),
                shards: Vec::new(),
                ranges: Vec::new(),
                partitioned: false,
            },
        );
        *self = db.detect_partitioned();
    }

    /// Whether the database is partitioned.
    pub fn is_partitioned(&self) -> bool {
        self.partitioned
    }

    /// Makes the database partitioned (every shard; it must never have held a document).
    pub fn set_partitioned(&mut self) -> Result<(), Error> {
        self.shards.iter().try_for_each(Range::set_partitioned)?;
        self.partitioned = true;
        Ok(())
    }

    /// The shard index a key of the hash space falls in.
    fn index_of_hash(&self, h: u32) -> usize {
        self.ranges
            .iter()
            .position(|(lo, hi)| (*lo..=*hi).contains(&h))
            .expect("the ranges cover the hash space")
    }

    /// The shard holding a partition's documents.
    pub fn partition_shard(&self, partition: &str) -> &Range {
        &self.shards[self.index_of_hash(crc32fast::hash(partition.as_bytes()))]
    }

    /// A partition's counts and sizes: its shard's (`fabric:get_partition_info/2`).
    pub fn partition_info(&self, partition: &str) -> Result<fairdb_db::PartitionInfo, Error> {
        self.partition_shard(partition).partition_info(partition)
    }

    /// Every partition's counts and sizes, summed over the shards.
    pub fn partitions_total(&self) -> Result<fairdb_db::PartitionInfo, Error> {
        let mut sum = fairdb_db::PartitionInfo::default();
        for d in &self.shards {
            sum = sum.plus(d.partitions_total()?);
        }
        Ok(sum)
    }

    /// How many shards.
    pub fn q(&self) -> usize {
        self.shards.len()
    }

    /// The ranges, in order, each with its copies.
    pub fn shards(&self) -> &[Range] {
        &self.shards
    }

    /// The copies on this node.
    pub fn local_shards(&self) -> impl Iterator<Item = &Database> {
        self.shards
            .iter()
            .flat_map(|r| r.copies().iter().filter_map(Shard::local))
    }

    /// The copy of range `i` on this node.
    pub fn local_copy(&self, i: usize) -> Option<&Database> {
        self.shards.get(i)?.copies().iter().find_map(Shard::local)
    }

    /// Whether a copy is on another node (its changes come with no local notification).
    pub fn has_remote(&self) -> bool {
        self.shards
            .iter()
            .any(|r| r.copies().iter().any(|s| s.remote().is_some()))
    }

    /// What a cache of this database's design documents is kept by: each shard's instance
    /// and design-change count. None when a copy is on another node, whose changes this
    /// node does not see.
    pub fn design_key(&self) -> Option<Vec<(u64, u64)>> {
        if self.has_remote() {
            return None;
        }
        Some(self.local_shards().map(|d| (d.instance(), d.design_gen())).collect())
    }

    /// The hash ranges of the shards.
    pub fn shard_ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    /// The shard a document id belongs to.
    pub fn shard_index(&self, id: &str) -> usize {
        if self.shards.len() == 1 {
            return 0;
        }
        self.index_of_hash(hash_of(id, self.partitioned))
    }

    /// The range of a document.
    pub fn shard(&self, id: &str) -> &Range {
        &self.shards[self.shard_index(id)]
    }

    /// The only range, when there is one.
    pub fn single_shard(&self) -> Option<&Range> {
        match self.shards.as_slice() {
            [d] => Some(d),
            _ => None,
        }
    }

    // ---------------------------------------------------------------------------------------
    // documents: their shard's

    pub fn get_doc(&self, id: &str, rev: Option<&Rev>) -> Result<Doc, Error> {
        self.shard(id).get_doc(id, rev)
    }

    pub fn open_doc(&self, id: &str, o: &OpenOptions) -> Result<Object, Error> {
        self.shard(id).open_doc(id, o)
    }

    /// [`Db::open_doc`] as JSON text.
    pub fn open_doc_text(&self, id: &str, o: &OpenOptions) -> Result<fairdb_db::DocText, Error> {
        self.shard(id).open_doc_text(id, o)
    }

    /// [`fairdb_db::Database::open_doc_bjdata`] of the document's shard.
    pub fn open_doc_bjdata(&self, id: &str) -> Result<Option<(Vec<u8>, Rev)>, Error> {
        self.shard(id).open_doc_bjdata(id)
    }

    /// Documents (each at its revision, else its winner): one call per shard, the answers in
    /// the list's order.
    pub fn open_docs(
        &self,
        list: &[(String, Option<Rev>)],
        o: &OpenOptions,
    ) -> Result<Vec<Result<Object, Error>>, Error> {
        self.by_shard(list, |i| &i.0, |r, items| r.open_docs(items, o))
    }

    /// [`Db::open_docs`] as JSON text.
    pub fn open_docs_text(
        &self,
        list: &[(String, Option<Rev>)],
        o: &OpenOptions,
    ) -> Result<Vec<Result<Vec<u8>, Error>>, Error> {
        self.by_shard(list, |i| &i.0, |r, items| r.open_docs_text(items, o))
    }

    /// [`fairdb_db::Database::open_docs_bjdata`]: one call per shard, in the list's order.
    pub fn open_docs_bjdata(
        &self,
        list: &[(String, Option<Rev>)],
        o: &OpenOptions,
    ) -> Result<Vec<Result<Vec<u8>, Error>>, Error> {
        self.by_shard(list, |i| &i.0, |r, items| r.open_docs_bjdata(items, o))
    }

    /// One call per shard for the documents of a list, the answers in the list's order.
    fn by_shard<I: Clone + Send, T: Send>(
        &self,
        list: &[I],
        id: impl Fn(&I) -> &str,
        f: impl Fn(&Range, &[I]) -> Result<Vec<T>, Error> + Sync,
    ) -> Result<Vec<T>, Error> {
        if let Some(d) = self.single_shard() {
            return f(d, list);
        }
        let mut groups: Vec<(Vec<usize>, Vec<I>)> = (0..self.q()).map(|_| (Vec::new(), Vec::new())).collect();
        for (i, item) in list.iter().enumerate() {
            let g = &mut groups[self.shard_index(id(item))];
            g.0.push(i);
            g.1.push(item.clone());
        }
        let mut out: Vec<Option<T>> = (0..list.len()).map(|_| None).collect();
        let done = self.groups(groups, self.cost(Cost::Small), |r, items| f(r, &items))?;
        for (i, r) in done {
            out[i] = Some(r);
        }
        Ok(out.into_iter().map(|r| r.expect("every document answered")).collect())
    }

    /// What work on several shards costs: the calls to another node wait for it.
    fn cost(&self, here: Cost) -> Cost {
        if self.has_remote() {
            Cost::Wait
        } else {
            here
        }
    }

    /// `f` of every shard, at once when that pays ([`fan`]), the answers in the shards' order.
    fn each_shard<U: Send>(&self, here: Cost, f: impl Fn(&Range) -> Result<U, Error> + Sync) -> Result<Vec<U>, Error> {
        fan::each(self.shards.iter().collect(), self.cost(here), f)
    }

    /// `f` of each shard's part of a list, given with the parts' places in it: the answers
    /// with their places.
    #[allow(clippy::type_complexity)]
    fn groups<I: Send, U: Send>(
        &self,
        groups: Vec<(Vec<usize>, Vec<I>)>,
        cost: Cost,
        f: impl Fn(&Range, Vec<I>) -> Result<Vec<U>, Error> + Sync,
    ) -> Result<Vec<(usize, U)>, Error> {
        let with_some = groups.into_iter().enumerate().filter(|(_, g)| !g.1.is_empty());
        let parts = fan::each(with_some.collect(), cost, |(s, (idx, items))| {
            Ok::<_, Error>(idx.into_iter().zip(f(&self.shards[s], items)?).collect::<Vec<_>>())
        })?;
        Ok(parts.into_iter().flatten().collect())
    }

    /// [`Db::open_revs`] as JSON text.
    pub fn open_revs_text(
        &self,
        id: &str,
        which: &OpenRevs,
        latest: bool,
        o: &OpenOptions,
    ) -> Result<Vec<Result<Vec<u8>, Rev>>, Error> {
        self.shard(id).open_revs_text(id, which, latest, o)
    }

    pub fn open_revs(
        &self,
        id: &str,
        which: &OpenRevs,
        latest: bool,
        o: &OpenOptions,
    ) -> Result<Vec<Result<Object, Rev>>, Error> {
        self.shard(id).open_revs(id, which, latest, o)
    }

    pub fn revs_diff(&self, id: &str, revs: &[Rev]) -> Result<RevsDiff, Error> {
        self.shard(id).revs_diff(id, revs)
    }

    /// [`Db::revs_diff`] for many documents: one call per shard.
    /// [`Db::open_revs_text`] for many documents: one call per shard, the answers in the
    /// list's order.
    pub fn open_revs_texts(
        &self,
        list: &[(String, OpenRevs)],
        latest: bool,
        o: &OpenOptions,
    ) -> Result<Vec<Vec<Result<Vec<u8>, Rev>>>, Error> {
        self.by_shard(list, |i| &i.0, |r, items| r.open_revs_texts(items, latest, o))
    }

    pub fn revs_diffs(&self, list: &[(String, Vec<Rev>)]) -> Result<Vec<RevsDiff>, Error> {
        self.by_shard(list, |i| &i.0, |r, items| r.revs_diffs(items))
    }

    pub fn doc_info(&self, id: &str) -> Result<Option<fairdb_db::FullDocInfo>, Error> {
        self.shard(id).doc_info(id)
    }

    pub fn get_path(
        &self,
        id: &str,
        rev: Option<&Rev>,
        path: &[fairdb_bjdata::Step<'_>],
    ) -> Result<Option<JValue>, Error> {
        self.shard(id).get_path(id, rev, path)
    }

    pub fn raw_fields(&self, id: &str) -> Result<Option<Vec<u8>>, Error> {
        self.shard(id).raw_fields(id)
    }

    /// A document's stored fields, to read members from (see `fairdb_db::RawFields`).
    pub fn fields_of(&self, id: &str) -> Result<Option<fairdb_db::RawFields<'static>>, Error> {
        self.shard(id).fields_of(id)
    }

    /// How big a document is ([`fairdb_db::Database::doc_size`]).
    pub fn doc_size(&self, id: &str, rev: Option<&Rev>) -> Result<JValue, Error> {
        self.shard(id).doc_size(id, rev)
    }

    /// The `n` largest documents under an id prefix, over every shard.
    pub fn largest(&self, prefix: &str, n: usize) -> Result<Vec<JValue>, Error> {
        let each = self.each_shard(Cost::Large, |s| s.largest(prefix, n))?;
        let mut all: Vec<JValue> = each.into_iter().flatten().collect();
        all.sort_by(|a, b| {
            fairdb_db::sizes::stored_total(b)
                .cmp(&fairdb_db::sizes::stored_total(a))
                .then_with(|| {
                    a.get("id")
                        .and_then(JValue::as_str)
                        .cmp(&b.get("id").and_then(JValue::as_str))
                })
        });
        all.truncate(n);
        Ok(all)
    }

    pub fn attachment(&self, id: &str, rev: Option<&Rev>, name: &str) -> Result<StoredAtt, Error> {
        self.shard(id).attachment(id, rev, name)
    }

    /// An attachment's data, from the shard of the document it belongs to.
    pub fn attachment_data(&self, id: &str, a: &StoredAtt, range: Option<(u64, u64)>) -> Result<Vec<u8>, Error> {
        self.shard(id).attachment_data(a, range)
    }

    pub fn attachment_raw(&self, id: &str, a: &StoredAtt) -> Result<Vec<u8>, Error> {
        self.shard(id).attachment_raw(a)
    }

    /// Keeps an attachment's data from compaction in the copies on this node until the guards
    /// are dropped.
    pub fn hold_attachment(&self, id: &str, a: &StoredAtt) -> Vec<fairdb_db::HeldData> {
        let copies = self.shard(id).copies().iter().filter_map(Shard::local);
        copies.map(|d| d.hold_attachment(a)).collect()
    }

    /// The copies of a document's shard, for an attachment of it to be stored in as it comes.
    pub fn upload_to(&self, id: &str) -> Vec<Box<dyn fairdb_db::upload::Destination>> {
        self.shard(id).copies().iter().map(Shard::upload).collect()
    }

    /// An N-D array payload stored for a document.
    pub fn put_payload(&self, id: &str, data: &[u8]) -> Result<JValue, Error> {
        self.shard(id).put_payload(data)
    }

    /// Payloads stored by [`Db::put_payload`] for `id`, now committed in a revision (copies on
    /// other nodes release theirs after a while by themselves).
    pub fn settle_payloads(&self, id: &str, refs: &[JValue]) {
        for d in self.shard(id).copies().iter().filter_map(Shard::local) {
            d.settle_payloads(refs);
        }
    }

    pub fn payload_data(&self, id: &str, v: &JValue) -> Result<Vec<u8>, Error> {
        self.shard(id).payload_data(v)
    }

    pub fn render_value(&self, id: &str, v: &mut JValue, binary: bool) -> Result<(), Error> {
        self.shard(id).render_value(v, binary)
    }

    pub fn get_local(&self, id: &str) -> Result<Object, Error> {
        self.shard(id).get_local(id)
    }

    pub fn put_local(&self, doc: &Doc) -> Result<Rev, Error> {
        self.shard(&doc.id).put_local(doc)
    }

    // ---------------------------------------------------------------------------------------
    // writes: split by shard, answered in order

    pub fn update_docs(&self, docs: Vec<Doc>, opts: UpdateOptions) -> Result<Vec<Result<Rev, Error>>, Error> {
        self.update_docs_with(docs, opts, &fairdb_db::NoValidation)
    }

    pub fn update_docs_with(
        &self,
        docs: Vec<Doc>,
        opts: UpdateOptions,
        v: &dyn Validator,
    ) -> Result<Vec<Result<Rev, Error>>, Error> {
        if let Some(d) = self.single_shard() {
            return d.update_docs_with(docs, opts, v);
        }
        let n = docs.len();
        let mut groups: Vec<(Vec<usize>, Vec<Doc>)> = (0..self.q()).map(|_| (Vec::new(), Vec::new())).collect();
        for (i, d) in docs.into_iter().enumerate() {
            let g = &mut groups[self.shard_index(&d.id)];
            g.0.push(i);
            g.1.push(d);
        }
        let mut out: Vec<Option<Result<Rev, Error>>> = (0..n).map(|_| None).collect();
        // (each has a commit to wait for)
        for (i, r) in self.groups(groups, Cost::Wait, |s, docs| s.update_docs_with(docs, opts, v))? {
            out[i] = Some(r);
        }
        Ok(out.into_iter().map(|r| r.expect("every document answered")).collect())
    }

    pub fn purge(&self, reqs: &[(String, Vec<Rev>)]) -> Result<Vec<Vec<Rev>>, Error> {
        if let Some(d) = self.single_shard() {
            return d.purge(reqs);
        }
        let mut groups: Vec<(Vec<usize>, Vec<(String, Vec<Rev>)>)> =
            (0..self.q()).map(|_| (Vec::new(), Vec::new())).collect();
        for (i, r) in reqs.iter().enumerate() {
            let g = &mut groups[self.shard_index(&r.0)];
            g.0.push(i);
            g.1.push(r.clone());
        }
        let mut out = vec![Vec::new(); reqs.len()];
        for (i, r) in self.groups(groups, Cost::Wait, |s, rs| s.purge(&rs))? {
            out[i] = r;
        }
        Ok(out)
    }

    // ---------------------------------------------------------------------------------------
    // settings: on every shard, read from the first

    pub fn security(&self) -> Result<Option<JValue>, Error> {
        self.shards[0].security()
    }

    pub fn set_security(&self, sec: &JValue) -> Result<(), Error> {
        self.shards.iter().try_for_each(|d| d.set_security(sec))
    }

    pub fn revs_limit(&self) -> Result<u64, Error> {
        self.shards[0].revs_limit()
    }

    /// The database's `_auto_purge` settings.
    pub fn auto_purge(&self) -> Result<Option<JValue>, Error> {
        self.shards[0].auto_purge()
    }

    pub fn set_auto_purge(&self, props: &JValue) -> Result<(), Error> {
        self.shards.iter().try_for_each(|d| d.set_auto_purge(props))
    }

    pub fn purged_infos_limit(&self) -> Result<u64, Error> {
        self.shards[0].purged_infos_limit()
    }

    pub fn set_purged_infos_limit(&self, limit: u64) -> Result<(), Error> {
        self.shards.iter().try_for_each(|d| d.set_purged_infos_limit(limit))
    }

    pub fn set_revs_limit(&self, limit: u64) -> Result<(), Error> {
        self.shards.iter().try_for_each(|d| d.set_revs_limit(limit))
    }

    /// Which attachments this node's shards store gzip-encoded (each node applies its own
    /// `[attachments]` settings to the shards it holds).
    pub fn set_att_compression(&self, c: AttCompression) {
        for r in &self.shards {
            r.set_att_compression(&c);
        }
    }

    pub fn compact(&self) -> Result<(), Error> {
        self.shards.iter().try_for_each(Range::compact)
    }

    // ---------------------------------------------------------------------------------------
    // what spans shards

    /// Counts summed; `update_seq` is the sum of the shards' (it grows with every change, for
    /// the feeds' notifier); [`Db::seq`] is the vector.
    pub fn info(&self) -> Result<DbInfo, Error> {
        let mut out = DbInfo {
            update_seq: 0,
            doc_count: 0,
            doc_del_count: 0,
        };
        for i in self.each_shard(Cost::Small, Range::info)? {
            out.update_seq += i.update_seq;
            out.doc_count += i.doc_count;
            out.doc_del_count += i.doc_del_count;
        }
        Ok(out)
    }

    /// Each range's update sequence (tagged with the copy it is of).
    pub fn seq(&self) -> Result<SeqVec, Error> {
        Ok(SeqVec(self.each_shard(Cost::Small, Range::seq)?))
    }

    /// Where a feed of the changes from `time` (seconds since 1970) starts, per shard
    /// (`fabric:time_seq_since/2`).
    pub fn time_seq_since(&self, time: u64) -> Result<SeqVec, Error> {
        Ok(SeqVec(self.each_shard(Cost::Small, |r| r.time_seq_since(time))?))
    }

    /// Forgets every shard's time histogram.
    pub fn reset_time_seq(&self) -> Result<(), Error> {
        self.shards.iter().try_for_each(Range::reset_time_seq)
    }

    /// Bytes in use and free, summed.
    pub fn space(&self) -> Result<(u64, u64), Error> {
        let mut out = (0, 0);
        for (a, b) in self.each_shard(Cost::Small, Range::space)? {
            out.0 += a;
            out.1 += b;
        }
        Ok(out)
    }

    pub fn purge_seq(&self) -> Result<u64, Error> {
        Ok(self.each_shard(Cost::Small, Range::purge_seq)?.into_iter().sum())
    }

    /// Every shard's purges since `since` (of each), the shards' in turn.
    pub fn purged_infos(&self, since: u64) -> Result<Vec<PurgeInfo>, Error> {
        let mut out = Vec::new();
        for d in &self.shards {
            out.extend(d.purged_infos(since)?);
        }
        Ok(out)
    }

    /// `_all_docs` over every shard: each gives its first `skip + limit` rows of the range,
    /// the rows are merged in id order and then skipped and limited (`fabric_view_all_docs`).
    pub fn all_docs(&self, q: &AllDocsQuery) -> Result<AllDocs, Error> {
        if let Some(d) = self.single_shard() {
            return d.all_docs(q);
        }
        let per = AllDocsQuery {
            skip: 0,
            limit: q.limit.map(|l| l.saturating_add(q.skip)),
            ..q.clone()
        };
        let docs = match self.shards[0].copies() {
            [Shard::Local(d)] => d.info()?.doc_count * self.q() as u64,
            _ => u64::MAX,
        };
        let parts = self.each_shard(rows_cost(per.limit, docs), |d| d.all_docs(&per))?;
        Ok(merge_rows(parts, q.descending, q.skip, q.limit))
    }

    /// `_local_docs`, merged the same way (internal replication's checkpoints left out).
    pub fn local_docs(&self, q: &AllDocsQuery) -> Result<AllDocs, Error> {
        let mut r = self.local_docs_all(q)?;
        r.rows.retain(|row| !row.id.starts_with("_local/shard-sync-"));
        Ok(r)
    }

    fn local_docs_all(&self, q: &AllDocsQuery) -> Result<AllDocs, Error> {
        if let Some(d) = self.single_shard() {
            return d.local_docs(q);
        }
        let per = AllDocsQuery {
            skip: 0,
            limit: q.limit.map(|l| l.saturating_add(q.skip)),
            ..q.clone()
        };
        let parts = self.each_shard(Cost::Small, |d| d.local_docs(&per))?;
        Ok(merge_rows(parts, q.descending, q.skip, q.limit))
    }

    /// `_all_docs` with `keys`: each key from its shard, in the keys' order.
    pub fn all_docs_keys_with(&self, keys: &[String], include_docs: bool, o: &OpenOptions) -> Result<AllDocs, Error> {
        if let Some(d) = self.single_shard() {
            return d.all_docs_keys_with(keys, include_docs, o);
        }
        let mut groups: Vec<(Vec<usize>, Vec<String>)> = (0..self.q()).map(|_| (Vec::new(), Vec::new())).collect();
        for (i, k) in keys.iter().enumerate() {
            let g = &mut groups[self.shard_index(k)];
            g.0.push(i);
            g.1.push(k.clone());
        }
        let mut rows: Vec<Option<DocRow>> = (0..keys.len()).map(|_| None).collect();
        let mut total_rows = 0;
        let groups: Vec<_> = groups.into_iter().enumerate().collect();
        let parts = fan::each(groups, self.cost(Cost::Small), |(s, (idx, ks))| {
            Ok::<_, Error>((idx, self.shards[s].all_docs_keys_with(&ks, include_docs, o)?))
        })?;
        for (idx, part) in parts {
            total_rows += part.total_rows;
            for (i, r) in idx.into_iter().zip(part.rows) {
                rows[i] = Some(r);
            }
        }
        Ok(AllDocs {
            total_rows,
            offset: 0,
            rows: rows.into_iter().map(|r| r.expect("every key answered")).collect(),
        })
    }

    /// The live documents in id order (or reverse), each put through `eval` (on several
    /// threads) and handed to `sink` until it returns false
    /// ([`fairdb_db::Database::scan_docs_raw_par`]); of several shards merged.
    pub fn scan_docs_raw_par<T: Send>(
        &self,
        start: Option<&str>,
        end: Option<(&str, bool)>,
        descending: bool,
        eval: &(dyn Fn(&str, &Rev, &fairdb_db::RawFields<'_>) -> T + Sync),
        sink: &mut dyn FnMut(String, Rev, T) -> bool,
    ) -> Result<(), Error> {
        if let Some(d) = self.single_shard() {
            return d.scan_docs_raw_par(start, end, descending, eval, sink);
        }
        let read = |s: &Range, from: Option<&str>, n: usize| {
            let mut got = Vec::with_capacity(n);
            s.scan_docs_raw_par(from.or(start), end, descending, eval, &mut |id, rev, t| {
                got.push((id, rev, t));
                got.len() < n
            })?;
            Ok(got)
        };
        self.merged_scan(descending, &read, sink)
    }

    /// The live documents in id order (or reverse), raw, until `f` returns false; of several
    /// shards merged.
    pub fn scan_docs_raw(
        &self,
        start: Option<&str>,
        end: Option<(&str, bool)>,
        descending: bool,
        f: &mut dyn FnMut(String, Rev, &fairdb_db::RawFields<'_>) -> bool,
    ) -> Result<(), Error> {
        if let Some(d) = self.single_shard() {
            return d.scan_docs_raw(start, end, descending, f);
        }
        let read = |s: &Range, from: Option<&str>, n: usize| {
            let mut got = Vec::with_capacity(n);
            s.scan_docs_raw(from.or(start), end, descending, &mut |id, rev, b| {
                got.push((id, rev, b.clone_owned()));
                got.len() < n
            })?;
            Ok(got)
        };
        self.merged_scan(descending, &read, &mut |id, rev, b| f(id, rev, &b))
    }

    /// Merges the shards' documents in id order. `read(shard, from, n)` gives `n` of a
    /// shard's, or all there are, from an id on (`None`: from the start): a few first, then
    /// more each time, of all shards that run low at once.
    fn merged_scan<T: Send>(
        &self,
        descending: bool,
        read: &(dyn Fn(&Range, Option<&str>, usize) -> Result<Vec<(String, Rev, T)>, Error> + Sync),
        sink: &mut dyn FnMut(String, Rev, T) -> bool,
    ) -> Result<(), Error> {
        struct Cursor<T> {
            buf: std::collections::VecDeque<(String, Rev, T)>,
            /// The last id read: where to go on.
            last: Option<String>,
            done: bool,
        }
        let mut cursors: Vec<Cursor<T>> = (0..self.q())
            .map(|_| Cursor {
                buf: Default::default(),
                last: None,
                done: false,
            })
            .collect();
        // (a scan of a shard goes in runs of 16, 32, 64... documents: these are whole runs)
        let (mut run, mut n) = (16, 16);
        loop {
            if cursors.iter().any(|c| c.buf.is_empty() && !c.done) {
                let low: Vec<(&Range, &mut Cursor<T>)> = self
                    .shards
                    .iter()
                    .zip(&mut cursors)
                    .filter(|(_, c)| !c.done && c.buf.len() <= n / 4)
                    .collect();
                fan::each(low, self.cost(Cost::Small), |(shard, c)| {
                    let mut got = read(shard, c.last.as_deref(), n)?;
                    c.done = got.len() < n;
                    // the document to go on after comes first again (unless it is gone)
                    if got.first().is_some_and(|g| Some(&g.0) == c.last.as_ref()) {
                        got.remove(0);
                    }
                    if let Some(g) = got.last() {
                        c.last = Some(g.0.clone());
                    }
                    c.buf.extend(got);
                    Ok::<_, Error>(())
                })?;
                if n < 1000 {
                    run *= 2;
                    n += run;
                }
                continue;
            }
            let heads = cursors.iter().enumerate();
            let next = heads
                .filter_map(|(s, c)| c.buf.front().map(|x| (s, x.0.as_bytes())))
                .min_by(|a, b| {
                    let o = a.1.cmp(b.1);
                    if descending {
                        o.reverse()
                    } else {
                        o
                    }
                });
            let Some((s, _)) = next else { return Ok(()) };
            let (id, rev, t) = cursors[s].buf.pop_front().expect("a head");
            if !sink(id, rev, t) {
                return Ok(());
            }
        }
    }

    /// `_changes`: each shard's changes after its part of `since`, shard after shard (in
    /// reverse with `descending`). `f` gets the shard number with each change; it stops the
    /// feed by answering false. The answer is where to resume: a shard read to its end at its
    /// update sequence, the one `f` stopped in after the last change it took, those not
    /// reached where they were.
    pub fn changes(
        &self,
        since: &SeqVec,
        descending: bool,
        style: ChangesStyle,
        f: &mut dyn FnMut(usize, Change) -> bool,
    ) -> Result<SeqVec, Error> {
        if since.0.len() != self.q() {
            return Err(invalid("a sequence of another number of shards"));
        }
        let mut out = since.clone();
        let order: Vec<usize> = if descending {
            (0..self.q()).rev().collect()
        } else {
            (0..self.q()).collect()
        };
        for s in order {
            let mut stopped = false;
            let mut last = since.0[s];
            // (sequences come tagged with the copy read: see copies::split_seq)
            let upd = self.shards[s].changes(since.0[s], descending, style, &mut |c| {
                let seq = c.seq;
                if f(s, c) {
                    last = seq;
                    true
                } else {
                    stopped = true;
                    false
                }
            })?;
            if stopped {
                out.0[s] = last;
                return Ok(out);
            }
            out.0[s] = if descending {
                last
            } else {
                // a later sequence of the same copy; another copy's starts that range over
                let (uc, us) = copies::split_seq(upd);
                let (sc, ss) = copies::split_seq(since.0[s]);
                if uc == sc {
                    copies::tag_seq(uc, us.max(ss))
                } else {
                    upd
                }
            };
        }
        Ok(out)
    }

    /// Changes after `seq`, summed over the shards.
    pub fn pending_changes(&self, seq: &SeqVec) -> Result<u64, Error> {
        let each = self.shards.iter().zip(&seq.0).collect();
        let n = fan::each(each, self.cost(Cost::Small), |(d, s)| d.pending_changes(*s))?;
        Ok(n.into_iter().sum())
    }
}

/// What a listing costs, by its limit and how many rows there are.
pub fn rows_cost(limit: Option<u64>, rows: u64) -> Cost {
    if limit.unwrap_or(u64::MAX).min(rows) >= 2000 {
        Cost::Large
    } else {
        Cost::Small
    }
}

/// Rows of several shards' answers in id order, then skipped and limited; counts summed.
fn merge_rows(parts: Vec<AllDocs>, descending: bool, skip: u64, limit: Option<u64>) -> AllDocs {
    let total_rows: u64 = parts.iter().map(|p| p.total_rows).sum();
    let before: u64 = parts.iter().map(|p| p.offset).sum();
    let mut rows: Vec<DocRow> = parts.into_iter().flat_map(|p| p.rows).collect();
    rows.sort_by(|a, b| {
        let o = a.id.as_bytes().cmp(b.id.as_bytes());
        if descending {
            o.reverse()
        } else {
            o
        }
    });
    let rows: Vec<DocRow> = rows
        .into_iter()
        .skip(skip as usize)
        .take(limit.map_or(usize::MAX, |l| l as usize))
        .collect();
    AllDocs {
        total_rows,
        offset: (before + skip).min(total_rows),
        rows,
    }
}

/// Orders two ids as `_all_docs` does (raw bytes).
pub fn id_order(a: &str, b: &str) -> Ordering {
    a.as_bytes().cmp(b.as_bytes())
}
