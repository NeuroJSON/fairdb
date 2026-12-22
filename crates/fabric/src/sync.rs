//! Internal replication (`mem3_rep`): what one copy of a shard has, another gets.
//!
//! [`sync`] pushes the changes of a source copy after a sequence to a target copy: for each
//! changed document the target is asked which of its leaf revisions it lacks (`revs_diff`),
//! those are read from the source with their history and attachment data (`open_revs`) and
//! written to the target as replicated edits (`new_edits=false`, no validation: they were
//! validated when first written). Revision trees merge the same whatever order they come in,
//! so copies that took different writes converge, conflicts and all.

use fairdb_db::{ChangesStyle, Doc, Error, OpenOptions, OpenRevs, UpdateOptions};
use fairdb_jvalue::JValue;

use crate::remote::Shard;
use crate::wire::R;

/// Documents per round trip.
const BATCH: usize = 100;

/// What a sync did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    /// The source's sequence it got to (where the next sync starts).
    pub seq: u64,
    /// Changes looked at.
    pub seen: u64,
    /// Revisions the target lacked and got.
    pub sent: u64,
}

/// Pushes the source's changes after `since` to the target.
pub fn sync(source: &Shard, target: &Shard, since: u64) -> R<Synced> {
    sync_range(source, target, since, None)
}

/// Whether a document belongs to a range of the hash space (`None`: any); in a partitioned
/// database by its partition.
pub fn in_range(id: &str, range: Option<(u32, u32)>, partitioned: bool) -> bool {
    range.is_none_or(|(lo, hi)| (lo..=hi).contains(&crate::hash_of(id, partitioned)))
}

/// [`sync`] of the documents in a range of the hash space only (`None`: all): what a shard
/// split, or a shard dropped from a node, gives the shards that now hold its range.
pub fn sync_range(source: &Shard, target: &Shard, since: u64, range: Option<(u32, u32)>) -> R<Synced> {
    let mut out = Synced {
        seq: since,
        ..Default::default()
    };
    // a partitioned database's documents go by their partition, and a new shard of it is
    // partitioned too
    let partitioned = source.is_partitioned().unwrap_or(false);
    if partitioned && since == 0 && !target.is_partitioned().unwrap_or(true) {
        let _ = target.set_partitioned();
    }
    loop {
        let mut batch: Vec<(u64, String, Vec<fairdb_revtree::Rev>)> = Vec::new();
        source.changes(out.seq, false, ChangesStyle::AllDocs, &mut |c| {
            if batch.len() >= BATCH {
                return false;
            }
            batch.push((c.seq, c.id, c.revs));
            true
        })?;
        let Some(&(last, _, _)) = batch.last() else {
            break;
        };
        let mut docs = Vec::new();
        for (_, id, revs) in &batch {
            if id.starts_with("_local/") || !in_range(id, range, partitioned) {
                continue;
            }
            let missing = target.revs_diff(id, revs)?.missing;
            if missing.is_empty() {
                continue;
            }
            let found = source.open_revs(
                id,
                &OpenRevs::Revs(missing),
                false,
                &OpenOptions {
                    revs: true,
                    attachments: true,
                    ..Default::default()
                },
            )?;
            for d in found.into_iter().flatten() {
                docs.push(Doc::from_json(JValue::Object(d))?);
            }
        }
        out.seen += batch.len() as u64;
        if !docs.is_empty() {
            let n = docs.len() as u64;
            for r in target.update_docs_with(
                docs,
                UpdateOptions {
                    new_edits: false,
                    all_or_nothing: false,
                    max_partition_size: 0,
                },
                &fairdb_db::NoValidation,
            )? {
                // a revision the target refuses (corrupt...) stops the sync here, to be tried again
                if let Err(e) = r {
                    if !e.is_document_error() {
                        return Err(e);
                    }
                }
            }
            out.sent += n;
        }
        out.seq = last;
        if batch.len() < BATCH {
            break;
        }
    }
    // a copy made while its node was away has no security object yet: the source's
    if let (Ok(Some(sec)), Ok(None)) = (source.security(), target.security()) {
        target.set_security(&sec)?;
    }
    Ok(out)
}

/// The `_local` id a sync's checkpoint is kept under on the source copy (`mem3_rep`'s
/// `_local/shard-sync-...`).
pub fn checkpoint_id(target_node: &str) -> String {
    format!("_local/shard-sync-{target_node}")
}

/// The sequence a sync to `target_node` got to last time (0: never).
pub fn checkpoint(source: &Shard, target_node: &str) -> u64 {
    source
        .get_local(&checkpoint_id(target_node))
        .ok()
        .and_then(|o| o.get("seq").and_then(crate::wire::as_u64))
        .unwrap_or(0)
}

/// Records how far a sync to `target_node` got.
pub fn save_checkpoint(source: &Shard, target_node: &str, seq: u64) -> Result<(), Error> {
    let mut d = Doc {
        id: checkpoint_id(target_node),
        ..Default::default()
    };
    d.body.insert("seq".into(), JValue::UInt(seq));
    // _local revisions count up from the stored one
    if let Ok(cur) = source.get_local(&d.id) {
        if let Some(r) = cur.get("_rev").and_then(JValue::as_str) {
            d.revs = Doc::from_json(JValue::Object(
                [
                    ("_id".into(), JValue::Str(d.id.as_str().into())),
                    ("_rev".into(), JValue::Str(r.into())),
                ]
                .into_iter()
                .collect(),
            ))?
            .revs;
        }
    }
    source.put_local(&d).map(|_| ())
}

/// Copies the source's `_local` documents in a range (all but internal replication's
/// checkpoints, which are the source's own) to the target, where it has none of the same
/// id: replication checkpoints and the like survive a split (couch_db_split's
/// copy_local_docs).
pub fn copy_locals(source: &Shard, target: &Shard, range: Option<(u32, u32)>) -> R<u64> {
    let mut n = 0;
    let all = source.local_docs(&fairdb_db::AllDocsQuery {
        include_docs: true,
        ..Default::default()
    })?;
    for row in all.rows {
        if row.id.starts_with("_local/shard-sync-") || !in_range(&row.id, range, false) {
            continue;
        }
        if target.get_local(&row.id).is_ok() {
            continue;
        }
        let Some(mut body) = row.doc else { continue };
        body.shift_remove("_rev");
        let mut d = Doc::from_json(JValue::Object(body))?;
        d.revs = Default::default();
        target.put_local(&d)?;
        n += 1;
    }
    Ok(n)
}
