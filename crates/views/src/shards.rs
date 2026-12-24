//! Views of a database of several shards (docs/clustering.md): each shard keeps its own
//! index of its own documents; a query asks every shard and merges, as `fabric_view_map` and
//! `fabric_view_reduce` do.
//!
//! - Map rows merge in the index's order (key by the view's collation, then doc id, then
//!   value); skip and limit apply to the merged rows. `keys` go one at a time, in their order.
//!   `total_rows` is the shards' sum, `offset` too (plus skip).
//! - Reductions: each shard groups its rows and reduces them without finalizing; groups of
//!   equal keys are rereduced together (the built-ins in Rust, JavaScript by the function
//!   with `rereduce`), then finalized; skip and limit apply to the groups.
//! - `include_docs` opens each row's document (or the one its value links to) wherever it
//!   is, through the caller.

use std::cmp::Ordering;

use fairdb_collate::{compare_with, Collation};
use fairdb_db::OpenOptions;
use fairdb_fabric::{fan, rows_cost, Cost, Range, Shard};
use fairdb_jvalue::{JValue, Object};
use fairdb_revtree::Rev;

use crate::index::{ViewIndex, OVERFLOW};
use crate::query::{Row, ViewQuery, ViewResult};
use crate::reduce::{self, Reduce};
use crate::Error;

/// Opens a document of the sharded database: `(id, options)`.
pub type OpenDoc<'a> = &'a dyn Fn(&str, &OpenOptions) -> Result<Object, fairdb_db::Error>;

fn row_order(a: &Row, b: &Row, c: Collation) -> Ordering {
    compare_with(&a.key, &b.key, c)
        .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
        .then_with(|| compare_with(&a.value, &b.value, c))
}

impl ViewIndex {
    /// [`ViewIndex::query`] over the shards of a database.
    pub fn query_shards(
        &self,
        shards: &[Range],
        open: OpenDoc<'_>,
        view: &str,
        q: &ViewQuery,
    ) -> Result<ViewResult, Error> {
        if let [one] = shards {
            if let [Shard::Local(d)] = one.copies() {
                return self.query(d, view, q);
            }
        }
        let (_, def) = self
            .view(view)
            .ok_or_else(|| Error::NotFound(format!("missing_named_view: {view}")))?;
        let collation = def.collation;
        let reduces = q.reduce != Some(false) && def.reduce.is_some();
        // one key at a time, in the keys' order
        let ranges: Vec<ViewQuery> = match &q.keys {
            Some(keys) => {
                let mut list: Vec<ViewQuery> = keys
                    .iter()
                    .map(|k| ViewQuery {
                        keys: Some(vec![k.clone()]),
                        ..q.clone()
                    })
                    .collect();
                if q.descending {
                    list.reverse();
                }
                list
            }
            None => vec![q.clone()],
        };
        let order = |o: Ordering| if q.descending { o.reverse() } else { o };
        let mut update_seq = 0;
        if !reduces {
            let want = q.skip.saturating_add(q.limit.unwrap_or(u64::MAX));
            let mut rows: Vec<Row> = Vec::new();
            let mut total_rows = 0;
            let mut before = 0;
            // (without a limit every key is wanted; with one, a few at a time)
            let at_once = if q.limit.is_none() { ranges.len().max(1) } else { 16 };
            for (n, some) in ranges.chunks(at_once).enumerate() {
                let ask: Vec<ViewQuery> = some
                    .iter()
                    .map(|rq| ViewQuery {
                        skip: 0,
                        limit: Some(want - rows.len() as u64),
                        include_docs: false,
                        ..rq.clone()
                    })
                    .collect();
                let mut parts: Vec<Vec<Row>> = some.iter().map(|_| Vec::new()).collect();
                for answers in self.query_each(shards, view, &ask)? {
                    for (k, answer) in answers.into_iter().enumerate() {
                        let ViewResult::Map {
                            total_rows: t,
                            offset,
                            rows: r,
                            update_seq: s,
                        } = answer
                        else {
                            return Err(Error::Corrupt("a map query answered with reductions".into()));
                        };
                        if (n, k) == (0, 0) {
                            total_rows += t;
                            before += offset;
                            update_seq += s;
                        }
                        parts[k].extend(r);
                    }
                }
                for mut part in parts {
                    part.sort_by(|a, b| order(row_order(a, b, collation)));
                    rows.extend(part);
                }
                rows.truncate(want.min(usize::MAX as u64) as usize);
                if rows.len() as u64 >= want {
                    break;
                }
            }
            if ranges.is_empty() {
                // no keys: only the counts
                let count = ViewQuery {
                    limit: Some(0),
                    keys: None,
                    ..q.clone()
                };
                for answer in self.query_each(shards, view, &[count])?.into_iter().flatten() {
                    if let ViewResult::Map {
                        total_rows: t,
                        update_seq: s,
                        ..
                    } = answer
                    {
                        total_rows += t;
                        update_seq += s;
                    }
                }
            }
            let mut rows: Vec<Row> = rows
                .into_iter()
                .skip(q.skip as usize)
                .take(q.limit.map_or(usize::MAX, |l| l as usize))
                .collect();
            if q.include_docs {
                for row in &mut rows {
                    row.doc = Some(linked(open, row, q)?);
                }
            }
            let offset = if q.keys.is_some() {
                0
            } else {
                (before + q.skip).min(total_rows)
            };
            return Ok(ViewResult::Map {
                total_rows,
                offset,
                rows,
                update_seq,
            });
        }
        let red = def.reduce.clone().expect("reduces");
        let mut js = None;
        let mut groups: Vec<(JValue, JValue)> = Vec::new();
        let ask: Vec<ViewQuery> = ranges
            .iter()
            .map(|rq| ViewQuery {
                skip: 0,
                limit: None,
                unfinalized: true,
                ..rq.clone()
            })
            .collect();
        let mut parts: Vec<Vec<(JValue, JValue)>> = ask.iter().map(|_| Vec::new()).collect();
        for answers in self.query_each(shards, view, &ask)? {
            for (k, answer) in answers.into_iter().enumerate() {
                let ViewResult::Reduce { rows, update_seq: s } = answer else {
                    return Err(Error::Corrupt("a reduce query answered with rows".into()));
                };
                if k == 0 {
                    update_seq += s;
                }
                parts[k].extend(rows);
            }
        }
        for mut part in parts {
            // stable: the shards' order within a key does not matter to a reduce
            part.sort_by(|a, b| order(compare_with(&a.0, &b.0, collation)));
            let mut i = 0;
            while i < part.len() {
                let mut j = i + 1;
                while j < part.len() && compare_with(&part[i].0, &part[j].0, collation).is_eq() {
                    j += 1;
                }
                let key = part[i].0.clone();
                let values: Vec<JValue> = part[i..j].iter().map(|(_, v)| v.clone()).collect();
                groups.push((key, self.rereduce(&red, &mut js, values)?));
                i = j;
            }
        }
        let rows = groups
            .into_iter()
            .skip(q.skip as usize)
            .take(q.limit.map_or(usize::MAX, |l| l as usize))
            .collect();
        Ok(ViewResult::Reduce { rows, update_seq })
    }

    /// The answers of each shard to some queries, the shards asked at once when that pays:
    /// the rows are many, or an index has much to catch up with.
    fn query_each(&self, shards: &[Range], view: &str, list: &[ViewQuery]) -> Result<Vec<Vec<ViewResult>>, Error> {
        let mut cost = Cost::Small;
        let mut rows = 0;
        // (a reduction is mostly read from what the index keeps of it: that tells itself)
        let may_be_long =
            |q: &ViewQuery| q.keys.is_none() && !q.unfinalized && rows_cost(q.limit, u64::MAX) == Cost::Large;
        let long = list.iter().any(may_be_long);
        for c in shards.iter().filter_map(|r| r.copies().first()) {
            match c {
                Shard::Remote(_) => cost = Cost::Wait,
                Shard::Local(d) => {
                    if !long && self.is_fresh(d) {
                        continue;
                    }
                    let (behind, n) = self.weigh(d);
                    rows += n;
                    if behind && cost == Cost::Small {
                        cost = Cost::Large;
                    }
                }
            }
        }
        if cost == Cost::Small && long {
            cost = rows_cost(None, rows);
        }
        fan::each(shards.iter().collect(), cost, |r: &Range| {
            list.iter().map(|q| self.query_on(r, view, q)).collect()
        })
    }

    /// Whether this index has more changes to take in than a moment's worth, and the rows of
    /// its largest view.
    fn weigh(&self, d: &fairdb_db::Database) -> (bool, u64) {
        let seq = d.seqs().map_or(0, |s| s.0);
        match self.meta(d) {
            Ok(m) => (m.seq + 100 < seq, m.counts.iter().copied().max().unwrap_or(0)),
            Err(_) => (seq > 100, 0),
        }
    }

    /// A query on one range: its first copy that answers, here or on its node.
    fn query_on(&self, r: &Range, view: &str, q: &ViewQuery) -> Result<ViewResult, Error> {
        on_copies(r, |c| match c {
            Shard::Local(d) => self.query(d, view, q),
            Shard::Remote(x) => crate::remote::remote_query(x, self, view, q),
        })
    }

    /// The shards' reductions of one group as one, finalized.
    fn rereduce(
        &self,
        red: &Reduce,
        js: &mut Option<(fairdb_js::Js, fairdb_js::FnId)>,
        mut values: Vec<JValue>,
    ) -> Result<JValue, Error> {
        // a shard whose reduce overflowed answers with the error
        if let Some(e) = values
            .iter()
            .find(|v| v.as_object().is_some_and(|o| o.contains_key(OVERFLOW)))
        {
            return Ok(e.clone());
        }
        match red {
            Reduce::Js(src) => {
                if values.len() == 1 {
                    return Ok(values.pop().expect("one"));
                }
                if js.is_none() {
                    let j = self.js()?;
                    let f = j.compile(src)?;
                    *js = Some((j, f));
                }
                let (j, f) = js.as_ref().expect("set");
                let vs = serde_json::Value::Array(values.iter().map(serde_json::Value::from).collect());
                Ok(j.reduce(*f, &serde_json::Value::Null, &vs, true)?.into())
            }
            b => {
                let v = if values.len() == 1 {
                    values.pop().expect("one")
                } else {
                    reduce::builtin(b, &[], &values, true)?
                };
                Ok(reduce::finalize(b, v))
            }
        }
    }
}

/// The first copy's answer that is not "unavailable".
pub fn on_copies<T>(r: &Range, mut f: impl FnMut(&Shard) -> Result<T, Error>) -> Result<T, Error> {
    let mut last = None;
    for c in r.copies() {
        match f(c) {
            Err(Error::Db(fairdb_db::Error::Unavailable(m))) => last = Some(m),
            other => return other,
        }
    }
    Err(Error::Db(fairdb_db::Error::Unavailable(last.unwrap_or_default())))
}

/// `include_docs`: the row's document, or the one its value links to (`{"_id": ...}`).
fn linked(open: OpenDoc<'_>, row: &Row, q: &ViewQuery) -> Result<JValue, Error> {
    let (id, rev) = match &row.value {
        JValue::Object(o) if o.contains_key("_id") || o.contains_key("_rev") => (
            o.get("_id")
                .and_then(JValue::as_str)
                .map_or_else(|| row.id.clone(), String::from),
            o.get("_rev").and_then(JValue::as_str).and_then(|r| Rev::parse(r).ok()),
        ),
        _ => (row.id.clone(), None),
    };
    let o = OpenOptions {
        rev,
        conflicts: q.conflicts,
        attachments: q.attachments,
        att_encoding_info: q.att_encoding_info,
        times: q.times,
        max_inline: q.max_inline,
        ..Default::default()
    };
    match open(&id, &o) {
        Ok(d) => Ok(JValue::Object(d)),
        Err(fairdb_db::Error::NotFound(_)) => Ok(JValue::Null),
        Err(e) => Err(e.into()),
    }
}
