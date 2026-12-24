//! Automatic purging of deleted documents, after CouchDB's `couch_auto_purge_plugin`: what is
//! left of a document deleted longer ago than a database's time to live is purged.
//!
//! - **On** with `[couch_scanner_plugins] couch_auto_purge_plugin = true`, as in CouchDB: a
//!   pass when the server has started, then one every `[couch_auto_purge_plugin] repeat`
//!   (`1_day`; CouchDB by default only runs after a start).
//! - **The time to live** is the database's (`PUT /{db}/_auto_purge {"deleted_document_ttl":
//!   "30_days"}`), else `[couch_auto_purge_plugin] deleted_document_ttl`; none, or
//!   `infinity`, purges nothing.
//! - **The age** of a deletion is the time it was written in the shard file looked at.
//! - **In a cluster**, a range is looked after by the node of its first copy, and only while
//!   each of its copies answers: one that missed a purge would give the document back.
//! - `min_batch_size` (250) revisions at least are purged at a time, `max_batch_size` (500)
//!   at most, with a rest as long as each took; `dry_run = true` only counts; `log_level`
//!   (`info`) is the level of the report.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::Method;
use fairdb_db::ChangesStyle;
use fairdb_jvalue::{JValue, Object};
use fairdb_revtree::Rev;

use crate::couch::{Couch, DbHandle};
use crate::util::{json, ok_with, ApiError, ApiResult, Req};

const PLUGIN: &str = "couch_auto_purge_plugin";
const TTL: &str = "deleted_document_ttl";
const DAY: i64 = 86_400;

/// A time to live, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ttl {
    Never,
    /// (Below 0, which only the setting may be: before it was deleted, for tests.)
    After(i64),
}

/// `10_hours`, `1_day`... in seconds (`couch_scanner_util:parse_non_weekday_period/1`).
fn period(text: &str) -> Option<i64> {
    let (n, unit) = text.trim().split_once('_')?;
    let unit = match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hour" | "hours" => 3600,
        "day" | "days" => DAY,
        "week" | "weeks" => 7 * DAY,
        "mon" | "mons" | "month" | "months" => 30 * DAY,
        "year" | "years" => 365 * DAY,
        _ => return None,
    };
    n.parse::<i64>().ok().filter(|n| *n > 0)?.checked_mul(unit)
}

fn ttl(text: &str) -> Option<Ttl> {
    match text.trim() {
        "infinity" => Some(Ttl::Never),
        t => match t.strip_prefix('-') {
            Some(t) => period(t).map(|n| Ttl::After(-n)),
            None => period(t).map(Ttl::After),
        },
    }
}

/// `GET|PUT /{db}/_auto_purge`.
pub(crate) fn auto_purge_req(h: &DbHandle, req: &Req) -> ApiResult {
    match req.method {
        Method::GET | Method::HEAD => {
            let props = h.db.auto_purge()?.unwrap_or_else(|| JValue::Object(Object::new()));
            Ok(json(200, &props))
        }
        Method::PUT => {
            let JValue::Object(props) = req.json_body()? else {
                return Err(ApiError::bad_request("malformed auto purge body"));
            };
            for (k, v) in &props {
                if k.as_ref() != TTL {
                    return Err(ApiError::bad_request("invalid auto purge property"));
                }
                if v.as_str().is_none_or(|t| t != "infinity" && period(t).is_none()) {
                    return Err(ApiError::bad_request("deleted_document_ttl must be a valid string"));
                }
            }
            h.db.set_auto_purge(&JValue::Object(props))?;
            Ok(json(201, &ok_with(vec![])))
        }
        _ => Err(ApiError::method_not_allowed("GET,PUT,HEAD")),
    }
}

fn set(couch: &Couch, key: &str) -> Option<String> {
    crate::node::setting(couch, PLUGIN, key)
}

fn number(couch: &Couch, key: &str, or: usize) -> usize {
    set(couch, key).and_then(|v| v.trim().parse().ok()).unwrap_or(or)
}

/// The time to live of a database's deleted documents, in seconds.
fn ttl_of(couch: &Couch, h: &DbHandle) -> Option<i64> {
    let own = match h.db.auto_purge() {
        Ok(p) => p.and_then(|p| p.get(TTL).and_then(JValue::as_str).and_then(ttl)),
        // not known: nothing is purged by the server's setting then
        Err(_) => return None,
    };
    match own.or_else(|| set(couch, TTL).as_deref().and_then(ttl))? {
        Ttl::Never => None,
        Ttl::After(n) => Some(n),
    }
}

/// One pass over every database; how many revisions were purged.
pub(crate) fn pass(couch: &Couch) -> usize {
    let mut all = 0;
    for name in couch.all_dbs() {
        let Ok(h) = couch.get_db(&name) else { continue };
        let Some(ttl) = ttl_of(couch, &h) else { continue };
        match purge_db(couch, &h, ttl) {
            Ok(0) => {}
            Ok(n) => {
                all += n;
                let level = set(couch, "log_level")
                    .and_then(|l| fairdb_log::Level::parse(l.trim()))
                    .unwrap_or(fairdb_log::Level::Info);
                let what = if dry(couch) { "to purge" } else { "purged" };
                fairdb_log::log!(level, "auto purge: {n} revisions of deleted documents {what} in {name}");
            }
            Err(e) => fairdb_log::warning!("auto purge of {name}: {}", e.reason),
        }
    }
    all
}

fn dry(couch: &Couch) -> bool {
    set(couch, "dry_run").is_some_and(|v| v.trim() == "true")
}

fn purge_db(couch: &Couch, h: &DbHandle, ttl: i64) -> Result<usize, ApiError> {
    let least = number(couch, "min_batch_size", 250).max(1);
    let most = number(couch, "max_batch_size", 500).max(least);
    let me = &couch.config.node_name;
    let mut count = 0;
    for (i, range) in h.db.shards().iter().enumerate() {
        if h.map
            .as_ref()
            .is_some_and(|m| m.nodes_of(i, me).first().is_some_and(|n| n != me))
        {
            continue;
        }
        for copy in range.copies() {
            copy.purge_seq()?;
        }
        let Some(d) = range.copies().iter().find_map(|c| c.local()) else {
            continue;
        };
        let before = i64::try_from(fairdb_db::time::now_ms())
            .unwrap_or(i64::MAX)
            .saturating_sub(ttl.saturating_mul(1000));
        let Ok(before) = u64::try_from(before) else { continue };
        // changes of no known time go by the time histogram
        let end = d.time_seq_since(before / 1000)?;
        let mut since = 0;
        loop {
            // a batch, then the purge: what it changes is not read under it
            let mut batch: Vec<(String, Vec<Rev>)> = Vec::new();
            let (mut revs, mut last) = (0, None);
            d.changes(since, false, ChangesStyle::AllDocs, &mut |c| {
                let old = if c.time == 0 { c.seq <= end } else { c.time <= before };
                if !old {
                    return false;
                }
                last = Some(c.seq);
                if c.deleted {
                    // (more leaves than fit in a request: the rest at the next pass)
                    let leaves: Vec<Rev> = c.revs.into_iter().take(most - revs).collect();
                    revs += leaves.len();
                    batch.push((c.id, leaves));
                }
                revs < least
            })?;
            if !batch.is_empty() {
                count += revs;
                if !dry(couch) {
                    let t = Instant::now();
                    h.db.purge(&batch)?;
                    h.notify(h.db.info()?.update_seq);
                    std::thread::sleep(t.elapsed().min(Duration::from_secs(5)));
                }
            }
            match last {
                Some(l) if revs >= least => since = l,
                _ => break,
            }
        }
    }
    Ok(count)
}

/// Starts the passes, while the plugin is on.
pub(crate) fn start(couch: &Arc<Couch>) {
    let me = Arc::downgrade(couch);
    let _ = std::thread::Builder::new().name("auto-purge".into()).spawn(move || {
        let mut last: Option<Instant> = None;
        loop {
            match me.upgrade() {
                Some(c) => {
                    let on = crate::node::setting(&c, "couch_scanner_plugins", PLUGIN);
                    let every = set(&c, "repeat").as_deref().and_then(period).unwrap_or(DAY);
                    let due = last.is_none_or(|t| t.elapsed().as_secs() >= every.unsigned_abs());
                    if due && on.is_some_and(|v| v.trim() == "true") {
                        last = Some(Instant::now());
                        pass(&c);
                    }
                }
                None => return,
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{period, ttl, Ttl};

    #[test]
    fn periods() {
        for (t, n) in [
            ("1000_sec", Some(1000)),
            ("30_min", Some(1800)),
            ("8_hours", Some(28_800)),
            ("2_h", Some(7200)),
            ("3_weeks", Some(1_814_400)),
            ("1_month", Some(2_592_000)),
            ("2_years", Some(63_072_000)),
            ("1_m", None),
            ("1_ms", None),
            ("0_days", None),
            ("-1_days", None),
            ("1 day", None),
            ("", None),
            ("9223372036854775807_years", None),
        ] {
            assert_eq!(period(t), n, "{t}");
        }
        assert_eq!(ttl("infinity"), Some(Ttl::Never));
        assert_eq!(ttl("-6_hour"), Some(Ttl::After(-21_600)));
        assert_eq!(ttl("soon"), None);
    }
}
