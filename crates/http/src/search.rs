//! Full-text search: CouchDB's `_search` (dreyfus, Lucene in Clouseau) and `_nouveau` APIs,
//! answered by [`fairdb_search`] in-process.
//!
//! - `GET|POST /{db}/_design/{ddoc}/_search/{index}`, `.../_search_info/{index}`,
//!   `.../_search_disk_size/{index}`, `POST /{db}/_search_cleanup`, `/_search_analyze`;
//! - `GET|POST /{db}/_design/{ddoc}/_nouveau/{index}`, `.../_nouveau_info/{index}`,
//!   `POST /{db}/_nouveau_cleanup`, `POST /_nouveau_analyze`;
//! - `GET /{db}/_index_info` (`type=view|search|nouveau`): every index of the database.

use std::sync::Arc;
use std::time::Instant;

use axum::http::Method;
use fairdb_db::OpenOptions;
use fairdb_fabric::{fan, Cost};
use fairdb_jvalue::{JValue, Object};
use fairdb_search::analyzer::Flavor;
use fairdb_search::engine::{Engine, SearchDef};
use fairdb_search::search::{self, Request};

use crate::couch::{Couch, DbHandle};
use crate::util::{json, obj, ok_with, s, ApiError, ApiResult, Req};

pub fn search_error(e: fairdb_search::Error) -> ApiError {
    match e {
        fairdb_search::Error::BadRequest(m) => ApiError::new(400, "bad_request", m),
        fairdb_search::Error::NotFound(m) => ApiError::new(404, "not_found", m),
        fairdb_search::Error::Internal(m) => ApiError::new(500, "search_error", m),
        fairdb_search::Error::Js(e) => ApiError::new(500, "os_process_error", e.to_string()),
        fairdb_search::Error::Db(e) => ApiError::new(e.status(), e.error(), e.reason()),
    }
}

/// The partition a search is limited to (`partition=`, `/_partition/{p}/...`), checked
/// against the index's design document: a partitioned one answers partition queries only, a
/// global one global ones only.
fn partition_of(h: &DbHandle, ddoc: &str, p: &Params) -> Result<Option<String>, ApiError> {
    let mut given = p.all("partition");
    let first = given.next().cloned();
    if given.any(|v| Some(v) != first.as_ref()) {
        return Err(qp("Conflicting value for `partition`"));
    }
    let partition = match first {
        None => None,
        Some(JValue::Str(v)) => {
            fairdb_db::partition::validate_partition(&v)?;
            Some(v.to_string())
        }
        Some(_) => return Err(qp("`partition` must be a string")),
    };
    let d = h.db.open_doc(ddoc, &OpenOptions::default())?;
    let partitioned = matches!(
        fairdb_views::with_partition_default(&d, h.db.is_partitioned())
            .get("options")
            .and_then(|o| o.get("partitioned")),
        Some(JValue::Bool(true))
    );
    match (partitioned, &partition) {
        (true, None) => Err(qp("`partition` parameter is mandatory for queries to this index.")),
        (false, Some(_)) => Err(ApiError::bad_request("`partition` not supported on this index")),
        _ => Ok(partition),
    }
}

fn qp(m: &str) -> ApiError {
    ApiError::new(400, "query_parse_error", m.to_string())
}

/// An index of a design document.
fn def_of(h: &DbHandle, ddoc: &str, name: &str, flavor: Flavor) -> Result<Arc<SearchDef>, ApiError> {
    h.design_read(&format!("search {flavor:?} {ddoc} {name}"), || {
        let d = h.db.open_doc(ddoc, &OpenOptions::default())?;
        SearchDef::from_ddoc(ddoc, &d, flavor, name).map_err(search_error)
    })
}

/// The index of each local shard, brought up to date unless `update` is false.
fn engines(h: &DbHandle, def: &SearchDef, update: bool) -> Result<(Vec<Arc<Engine>>, u64), ApiError> {
    let t0 = Instant::now();
    let mut files = Vec::new();
    let mut cost = Cost::Small;
    for r in h.db.shards() {
        let d = r
            .copies()
            .iter()
            .find_map(|c| c.local())
            .ok_or_else(|| ApiError::new(501, "not_implemented", "search over shards of other nodes"))?;
        let e = Engine::open(d, def).map_err(search_error)?;
        // much to index: the shards at once
        if update && d.pending_changes(e.meta().seq).is_ok_and(|n| n > 100) {
            cost = Cost::Large;
        }
        files.push((d, e));
    }
    let out = fan::each(files, cost, |(d, e)| {
        if update {
            e.update(d).map_err(search_error)?;
        }
        Ok::<_, ApiError>(e)
    })?;
    Ok((out, t0.elapsed().as_micros().max(1) as u64))
}

fn str_list(v: &JValue, what: &str) -> Result<Vec<String>, ApiError> {
    match v {
        JValue::Str(s) => Ok(vec![s.to_string()]),
        JValue::Array(a) => a
            .iter()
            .map(|x| match x {
                JValue::Str(s) => Ok(s.to_string()),
                _ => Err(qp(&format!("all items in {what} parameter must be strings"))),
            })
            .collect(),
        _ => Err(qp(&format!("{what} parameter must be a list of strings"))),
    }
}

fn int(v: &JValue, what: &str) -> Result<i64, ApiError> {
    match v {
        JValue::Int(i) => Ok(*i),
        JValue::UInt(u) => Ok(*u as i64),
        JValue::Str(s) => s
            .trim()
            .parse()
            .map_err(|_| qp(&format!("Invalid value for {what}: {s}"))),
        _ => Err(qp(&format!("Invalid value for {what}"))),
    }
}

fn boolean(v: &JValue, what: &str) -> Result<bool, ApiError> {
    match v {
        JValue::Bool(b) => Ok(*b),
        JValue::Str(s) if &**s == "true" => Ok(true),
        JValue::Str(s) if &**s == "false" => Ok(false),
        _ => Err(qp(&format!("Invalid value for {what}"))),
    }
}

/// A request's parameters: from the query string (values JSON where CouchDB decodes them)
/// for GET, from the JSON body for POST.
struct Params {
    vals: Vec<(String, JValue)>,
}

impl Params {
    fn of(req: &Req, flavor: Flavor) -> Result<Params, ApiError> {
        let mut vals = Vec::new();
        // parameters whose query-string values are JSON
        let json_names: &[&str] = match flavor {
            Flavor::Search => &[
                "sort",
                "limit",
                "group_sort",
                "include_fields",
                "counts",
                "ranges",
                "drilldown",
                "highlight_fields",
                "highlight_pre_tag",
                "highlight_post_tag",
            ],
            Flavor::Nouveau => &["sort", "ranges", "counts"],
        };
        if req.method == Method::POST {
            for (k, v) in req.json_object()? {
                vals.push((k.to_string(), v));
            }
            if let Some(p) = req.param("partition") {
                vals.push(("partition".into(), s(p)));
            }
        } else {
            for (k, v) in &req.query {
                let val = if json_names.contains(&k.as_str()) {
                    match serde_json::from_str::<serde_json::Value>(v) {
                        Ok(j) => JValue::from(j),
                        // Nouveau's sort may be a bare field name
                        Err(_) if flavor == Flavor::Nouveau && k == "sort" => s(v),
                        Err(_) => return Err(qp(&format!("Invalid value for {k}: {v}"))),
                    }
                } else {
                    s(v)
                };
                vals.push((k.clone(), val));
            }
        }
        Ok(Params { vals })
    }

    fn get(&self, k: &str) -> Option<&JValue> {
        self.vals.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v)
    }

    fn all<'a>(&'a self, k: &'a str) -> impl Iterator<Item = &'a JValue> + 'a {
        self.vals.iter().filter(move |(n, _)| n == k).map(|(_, v)| v)
    }
}

/// `_search`'s parameters (dreyfus_httpd), checked.
fn search_request(p: &Params, max_limit: i64) -> Result<(Request, bool, bool), ApiError> {
    let mut r = Request {
        limit: 25,
        group_limit: 1,
        top_n: usize::MAX,
        ..Default::default()
    };
    let q = p.get("q").or_else(|| p.get("query"));
    r.q = match q {
        Some(JValue::Str(s)) => s.to_string(),
        Some(_) => return Err(qp("q must be a string")),
        None => return Err(qp("Query must include a 'q' or 'query' argument")),
    };
    if let Some(v) = p.get("limit") {
        let n = int(v, "limit")?;
        if n > max_limit {
            return Err(qp(&format!(
                "Value for limit is too large, must not exceed {max_limit}"
            )));
        }
        if n < 0 {
            return Err(qp("limit must be greater than or equal to zero"));
        }
        r.limit = n as usize;
    }
    if let Some(v) = p.get("sort") {
        r.sort = Some(str_list(v, "sort")?);
    }
    if let Some(JValue::Str(b)) = p.get("bookmark") {
        r.bookmark = Some(b.to_string());
    }
    let mut include_docs = false;
    if let Some(v) = p.get("include_docs") {
        include_docs = boolean(v, "include_docs")?;
    }
    let mut stale = false;
    if let Some(v) = p.get("stale") {
        match v {
            JValue::Str(s) if &**s == "ok" => stale = true,
            _ => return Err(qp("stale only available as stale=ok")),
        }
    }
    if let Some(v) = p.get("include_fields") {
        r.include_fields = Some(str_list(v, "include_fields")?);
    }
    if let Some(v) = p.get("counts") {
        r.counts = Some(str_list(v, "counts")?);
    }
    r.ranges = p.get("ranges").cloned();
    // drill-down: one dimension per parameter, or a list of them in one
    for v in p.all("drilldown") {
        match v {
            JValue::Array(a) if a.first().is_some_and(|x| matches!(x, JValue::Array(_))) => {
                r.drilldown = a.iter().map(|d| str_list(d, "drilldown")).collect::<Result<_, _>>()?;
            }
            v => r.drilldown.push(str_list(v, "drilldown")?),
        }
    }
    for (name, field) in [("group_by", true), ("group_field", true)] {
        if let (Some(JValue::Str(g)), true) = (p.get(name), field) {
            r.group_field = Some(g.to_string());
        }
    }
    if let Some(v) = p.get("group_sort") {
        r.group_sort = Some(str_list(v, "group_sort")?);
    }
    if let Some(v) = p.get("group_limit") {
        let n = int(v, "group_limit")?;
        if n <= 0 {
            return Err(qp("group_limit must be greater than zero"));
        }
        if n > 200 {
            return Err(qp("Value for group_limit is too large, must not exceed 200"));
        }
        r.group_limit = n as usize;
    }
    if let Some(v) = p.get("highlight_fields") {
        r.highlight_fields = Some(str_list(v, "highlight_fields")?);
    }
    let tag = |k: &str| match p.get(k) {
        Some(JValue::Str(s)) => Some(s.to_string()),
        _ => None,
    };
    r.highlight_pre_tag = tag("highlight_pre_tag");
    r.highlight_post_tag = tag("highlight_post_tag");
    for (k, slot) in [
        ("highlight_number", &mut r.highlight_number),
        ("highlight_size", &mut r.highlight_size),
    ] {
        if let Some(v) = p.get(k) {
            let n = int(v, k)?;
            if n <= 0 {
                return Err(qp(&format!("{k} must be greater than zero")));
            }
            *slot = Some(n as usize);
        }
    }
    Ok((r, include_docs, !stale))
}

/// `_nouveau`'s parameters (nouveau_httpd), checked.
fn nouveau_request(p: &Params) -> Result<(Request, bool, bool), ApiError> {
    let mut r = Request {
        limit: 25,
        group_limit: 1,
        top_n: 10,
        ..Default::default()
    };
    r.q = match p.get("q") {
        Some(JValue::Str(s)) => s.to_string(),
        _ => return Err(qp("q parameter is mandatory")),
    };
    if let Some(JValue::Str(l)) = p.get("locale") {
        r.locale = Some(l.to_string());
    }
    if let Some(v) = p.get("limit") {
        let n = int(v, "limit").map_err(|_| qp("limit parameter must be an integer"))?;
        if n <= 0 {
            return Err(qp("limit parameter must be greater than zero"));
        }
        r.limit = n as usize;
    }
    if let Some(v) = p.get("top_n") {
        let n = int(v, "top_n").map_err(|_| qp("top_n parameter must be an integer"))?;
        if n <= 0 {
            return Err(qp("top_n parameter must be greater than zero"));
        }
        r.top_n = n as usize;
    }
    if let Some(v) = p.get("sort") {
        r.sort = Some(str_list(v, "sort")?);
    }
    if let Some(v) = p.get("counts") {
        r.counts = Some(str_list(v, "counts")?);
    }
    if let Some(v) = p.get("ranges") {
        if !matches!(v, JValue::Object(_)) {
            return Err(qp("ranges must be an object"));
        }
        r.ranges = Some(v.clone());
    }
    if let Some(JValue::Str(b)) = p.get("bookmark") {
        r.bookmark = Some(b.to_string());
    }
    let update = match p.get("update") {
        None => true,
        Some(v) => boolean(v, "update")?,
    };
    let include_docs = match p.get("include_docs") {
        None => false,
        Some(v) => boolean(v, "include_docs")?,
    };
    Ok((r, include_docs, update))
}

fn timeout() -> ApiError {
    ApiError::new(
        500,
        "timeout",
        "The request could not be processed in a reasonable amount of time.",
    )
}

/// `GET|POST /{db}/_design/{ddoc}/_search/{index}` and `.../_nouveau/{index}`.
pub fn search_req(couch: &Couch, h: &DbHandle, ddoc: &str, name: &str, flavor: Flavor, req: &Req) -> ApiResult {
    if req.method != Method::GET && req.method != Method::POST {
        return Err(ApiError::method_not_allowed("GET,POST"));
    }
    let started = Instant::now();
    let deadline = crate::node::setting(couch, "fabric", "search_timeout").and_then(|v| v.trim().parse::<u64>().ok());
    let p = Params::of(req, flavor)?;
    let partition = partition_of(h, ddoc, &p)?;
    // a partition query may ask for more ([dreyfus] max_limit_partitions)
    let max_limit = if partition.is_some() {
        crate::node::setting(couch, "dreyfus", "max_limit_partitions")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(2000)
    } else {
        crate::node::setting(couch, "dreyfus", "max_limit")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(200)
    };
    let (mut r, include_docs, update) = match flavor {
        Flavor::Search => search_request(&p, max_limit)?,
        Flavor::Nouveau => nouveau_request(&p)?,
    };
    if partition.is_some() {
        // dreyfus_httpd:validate_search_restrictions/1
        let given = [
            ("counts", r.counts.is_some()),
            ("group_field", r.group_field.is_some()),
            ("ranges", r.ranges.is_some()),
            ("drilldown", !r.drilldown.is_empty()),
        ];
        if let Some((k, _)) = given.iter().find(|(_, on)| *on) {
            return Err(qp(&format!("`partition` and `{k}` are incompatible")));
        }
    }
    r.partition = partition;
    let def = def_of(h, ddoc, name, flavor)?;
    let filter = crate::access::doc_filter(h, req)?;
    if filter.is_some() && (r.counts.is_some() || r.ranges.is_some() || r.group_field.is_some()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "counts, ranges and groups are for database admins when documents have readers (doc_readers)",
        ));
    }
    let (mut merged, latency) = run_search(h, &def, &r, update)?;
    if let Some(f) = &filter {
        merged.hits.retain(|hit| f.admits_id(h, &hit.id));
    }
    if deadline.is_some_and(|ms| started.elapsed().as_millis() as u64 >= ms) {
        return Err(timeout());
    }
    let open = |id: &str| h.db.open_doc(id, &OpenOptions::default()).ok().map(JValue::Object);
    let body = search::respond(&merged, &r, flavor, include_docs, &open, latency);
    Ok(req.reply(200, &body))
}

/// A search over every shard of the database, merged; and how long bringing the indexes up
/// to date took (µs). With `update` false, an index never built is not found.
pub(crate) fn run_search(
    h: &DbHandle,
    def: &SearchDef,
    r: &Request,
    update: bool,
) -> Result<(search::Partial, u64), ApiError> {
    let (engines, latency) = engines(h, def, update)?;
    if !update && engines.iter().all(|e| !e.built()) {
        return Err(ApiError::not_found(format!("index {} has not been built", def.name)));
    }
    let cost = fairdb_fabric::rows_cost(Some(r.limit as u64), u64::MAX);
    let parts = fan::each(engines.iter().collect(), cost, |e: &Arc<Engine>| {
        search::run(e, r).map_err(search_error)
    })?;
    let merged = match engines.first() {
        Some(e) => search::merge(parts, r, e).map_err(search_error)?,
        None => search::Partial::default(),
    };
    Ok((merged, latency))
}

/// `GET|POST /{db}/_design/{ddoc}/_view/{view}/_search?q=...` (FairDB): full-text search
/// over a view's rows. Each row is indexed by its key (`key`, `key.0`, ...), value (`value`,
/// `value.name`, ...) and document id (`id`), every string also in the default field; the
/// query, sort, bookmarks, counts and ranges are `_search`'s. Rows answer as a view's do,
/// `{"id", "key", "value"}`, with their score (`order`).
pub fn view_search_req(couch: &Couch, h: &DbHandle, ddoc: &str, view: &str, req: &Req) -> ApiResult {
    if req.method != Method::GET && req.method != Method::POST {
        return Err(ApiError::method_not_allowed("GET,POST"));
    }
    let p = Params::of(req, Flavor::Search)?;
    let max_limit = crate::node::setting(couch, "dreyfus", "max_limit")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(200);
    let (r, include_docs, update) = search_request(&p, max_limit)?;
    let def = h.design_read(&format!("view search {ddoc} {view}"), || {
        let d = h.db.open_doc(ddoc, &OpenOptions::default())?;
        SearchDef::for_view(ddoc, &d, view).map_err(search_error)
    })?;
    let filter = crate::access::doc_filter(h, req)?;
    if filter.is_some() && (r.counts.is_some() || r.ranges.is_some() || r.group_field.is_some()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "counts, ranges and groups are for database admins when documents have readers (doc_readers)",
        ));
    }
    let (mut merged, _) = run_search(h, &def, &r, update)?;
    if let Some(f) = &filter {
        merged.hits.retain(|hit| f.admits_id(h, &hit.id));
    }
    let open = |id: &str| h.db.open_doc(id, &OpenOptions::default()).ok().map(JValue::Object);
    let body = search::respond(&merged, &r, Flavor::Search, false, &open, 0);
    // rows as a view's: id, key, value (the stored fields), and the score
    let JValue::Object(mut o) = body else {
        return Ok(req.reply(200, &body));
    };
    if let Some(JValue::Array(rows)) = o.get_mut("rows") {
        for (row, hit) in rows.iter_mut().zip(&merged.hits) {
            let mut n = Object::new();
            n.insert("id".into(), s(&hit.id));
            n.insert(
                "key".into(),
                hit.fields.get("key").map_or(JValue::Null, |v| JValue::from(v.clone())),
            );
            n.insert(
                "value".into(),
                hit.fields
                    .get("value")
                    .map_or(JValue::Null, |v| JValue::from(v.clone())),
            );
            if let Some(order) = row.get("order") {
                n.insert("order".into(), order.clone());
            }
            if include_docs {
                n.insert("doc".into(), open(&hit.id).unwrap_or(JValue::Null));
            }
            *row = JValue::Object(n);
        }
    }
    Ok(req.reply(200, &JValue::Object(o)))
}

/// The ids and keys of a view's rows that a full-text query finds (for `$text` in a view's
/// `_find`): `(doc id, key as JSON)`.
pub(crate) fn view_text_rows(
    h: &DbHandle,
    ddoc: &str,
    view: &str,
    q: &str,
    ids: Option<&std::collections::HashSet<&str>>,
) -> Result<std::collections::HashSet<(String, String)>, ApiError> {
    let def = h.design_read(&format!("view search {ddoc} {view}"), || {
        let d = h.db.open_doc(ddoc, &OpenOptions::default())?;
        SearchDef::for_view(ddoc, &d, view).map_err(search_error)
    })?;
    // only the rows of these documents: the search scores those alone
    let q = match ids {
        Some(ids) if !ids.is_empty() && ids.len() <= MAX_ID_TERMS => {
            let quoted: Vec<String> = ids
                .iter()
                .map(|i| format!("\"{}\"", i.replace('\\', "\\\\").replace('"', "\\\"")))
                .collect();
            format!("({q}) AND id:({})", quoted.join(" OR "))
        }
        _ => q.to_string(),
    };
    let r = Request {
        q,
        // every row found (a set, not a page)
        limit: usize::MAX,
        group_limit: 1,
        top_n: usize::MAX,
        ..Default::default()
    };
    let (part, _) = run_search(h, &def, &r, true)?;
    Ok(part
        .hits
        .iter()
        .map(|hit| {
            let key = hit.fields.get("key").map_or(JValue::Null, |v| JValue::from(v.clone()));
            (hit.id.clone(), key.to_json_string())
        })
        .collect())
}

/// The most document ids a view's `$text` adds to its query (more: the whole search, then
/// the rows kept).
const MAX_ID_TERMS: usize = 1024;

/// The numbers of an index, its shards' summed, as `_search_info` and `_nouveau_info` give
/// them.
fn info_of(h: &DbHandle, def: &SearchDef) -> Result<JValue, ApiError> {
    let mut seq = 0u64;
    let mut purge_seq = 0u64;
    let mut docs = 0u64;
    let mut disk = 0u64;
    let mut pending: Vec<u64> = Vec::new();
    for r in h.db.shards() {
        for c in r.copies() {
            let Some(d) = c.local() else { continue };
            let e = Engine::open(d, def).map_err(search_error)?;
            let m = e.meta();
            seq += m.seq;
            purge_seq += m.purge_seq;
            docs += e.doc_count();
            disk += e.disk_size();
            pending.push(d.pending_changes(m.seq).unwrap_or(0));
        }
    }
    let mut up = Object::new();
    let total: u64 = pending.iter().sum();
    up.insert(
        "minimum".into(),
        JValue::UInt(pending.iter().copied().min().unwrap_or(0)),
    );
    up.insert("preferred".into(), JValue::UInt(total));
    up.insert("total".into(), JValue::UInt(total));
    up.insert(
        "maximum".into(),
        JValue::UInt(pending.iter().copied().max().unwrap_or(0)),
    );
    up.insert("copies".into(), JValue::UInt(pending.len() as u64));
    up.insert("copies_expected".into(), JValue::UInt(pending.len() as u64));
    let mut o = Object::new();
    match def.flavor {
        Flavor::Search => {
            o.insert("pending_seq".into(), JValue::UInt(seq));
            o.insert("doc_del_count".into(), JValue::UInt(0));
            o.insert("doc_count".into(), JValue::UInt(docs));
            o.insert("disk_size".into(), JValue::UInt(disk));
            o.insert("committed_seq".into(), JValue::UInt(seq));
            o.insert("purge_seq".into(), JValue::UInt(purge_seq));
        }
        Flavor::Nouveau => {
            o.insert("update_seq".into(), JValue::UInt(seq));
            o.insert("purge_seq".into(), JValue::UInt(purge_seq));
            o.insert("num_docs".into(), JValue::UInt(docs));
            o.insert("disk_size".into(), JValue::UInt(disk));
        }
    }
    o.insert("signature".into(), s(def.signature()));
    o.insert("updates_pending".into(), JValue::Object(up));
    Ok(JValue::Object(o))
}

/// `GET .../_search_info/{index}`, `.../_search_disk_size/{index}`, `.../_nouveau_info/{index}`.
pub fn info_req(h: &DbHandle, ddoc: &str, name: &str, flavor: Flavor, disk_only: bool, req: &Req) -> ApiResult {
    if req.method != Method::GET {
        return Err(ApiError::method_not_allowed("GET"));
    }
    let def = def_of(h, ddoc, name, flavor)?;
    let mut info = info_of(h, &def)?;
    if disk_only {
        if let JValue::Object(o) = &info {
            info = obj(vec![(
                "disk_size",
                o.get("disk_size").cloned().unwrap_or(JValue::UInt(0)),
            )]);
        }
    }
    Ok(json(
        200,
        &obj(vec![("name", s(format!("{ddoc}/{name}"))), ("search_index", info)]),
    ))
}

/// The design documents of a database.
fn ddocs(h: &DbHandle) -> Result<Vec<(String, Object)>, ApiError> {
    let q = fairdb_db::AllDocsQuery {
        start: Some("_design/".into()),
        end: Some("_design0".into()),
        inclusive_end: false,
        include_docs: true,
        ..Default::default()
    };
    Ok(h.db
        .all_docs(&q)?
        .rows
        .into_iter()
        .filter_map(|r| r.doc.map(|d| (r.id, d)))
        .collect())
}

/// `POST /{db}/_search_cleanup` and `/{db}/_nouveau_cleanup`: removes the indexes no design
/// document defines.
pub fn cleanup_req(h: &DbHandle, flavor: Flavor, req: &Req) -> ApiResult {
    if req.method != Method::POST {
        return Err(ApiError::method_not_allowed("POST"));
    }
    let live: Vec<String> = ddocs(h)?
        .iter()
        .flat_map(|(id, d)| SearchDef::all(id, d, flavor))
        .map(|d| d.signature())
        .collect();
    for d in h.db.local_shards() {
        fairdb_search::engine::cleanup(d, flavor, &live);
    }
    Ok(json(202, &ok_with(vec![])))
}

/// The index types `_index_info` gathers (`chttpd_db:parse_index_info_types/2`): the query
/// string's `type` (comma-separated) wins over the body's (a list), each checked; none
/// means all three.
fn index_info_types(req: &Req, body: &Object) -> Result<[bool; 3], ApiError> {
    let parse = |names: Vec<String>| -> Result<[bool; 3], ApiError> {
        if names.is_empty() {
            return Err(qp("`type` must not be empty"));
        }
        let mut want = [false; 3];
        for n in names {
            match n.as_str() {
                "view" => want[0] = true,
                "search" => want[1] = true,
                "nouveau" => want[2] = true,
                other => return Err(qp(&format!("Invalid type: {other}. Must be view, search or nouveau"))),
            }
        }
        Ok(want)
    };
    let from_body = match body.get("type") {
        None => None,
        Some(JValue::Array(a)) if a.iter().all(|v| matches!(v, JValue::Str(_))) => {
            Some(parse(a.iter().filter_map(JValue::as_str).map(String::from).collect())?)
        }
        Some(_) => return Err(qp("`type` must be an array")),
    };
    let from_query: Vec<String> = req
        .query
        .iter()
        .filter(|(k, _)| k == "type")
        .flat_map(|(_, v)| {
            v.split(',')
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect();
    if req.query.iter().any(|(k, _)| k == "type") {
        return parse(from_query);
    }
    Ok(from_body.unwrap_or([true; 3]))
}

/// `GET|POST /{db}/_index_info` (CouchDB's `chttpd_db:handle_index_info_req/2`): the
/// indexes of a page of design documents, with each one's info. The design documents are
/// paged as `_design_docs` pages them (`limit`, `skip`, `startkey`, `endkey`,
/// `inclusive_end`, `descending`, `keys`); `total_rows` counts them, and `bookmark` is the
/// first one after the page (the next page's `startkey`), null at the end or for `keys`.
/// `type=view|search|nouveau` limits what is gathered. A request covers at most
/// `[chttpd] max_ddoc_number_for_index_info_req` (1000) design documents.
pub fn index_info_req(couch: &Couch, h: &DbHandle, req: &Req) -> ApiResult {
    let body = match req.method {
        Method::GET | Method::HEAD => Object::new(),
        Method::POST if req.body.is_empty() => Object::new(),
        Method::POST => req.json_object()?,
        _ => return Err(ApiError::method_not_allowed("GET,HEAD,POST")),
    };
    let want = index_info_types(req, &body)?;
    let max = crate::node::setting(couch, "chttpd", "max_ddoc_number_for_index_info_req")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(1000);
    // keys, from the body or the query string
    let keys = match req.json_param("keys").map_err(|e| qp(&e.reason))? {
        Some(k) => Some(k),
        None => body.get("keys").cloned(),
    };
    let keyed = match &keys {
        None => false,
        Some(JValue::Array(k)) => {
            if k.len() as u64 > max {
                return Err(ApiError::bad_request("too_many_keys"));
            }
            true
        }
        Some(_) => return Err(ApiError::bad_request("`keys` member must be an array.")),
    };
    // the limit asked for (none: all), and the page: at most `max`, one more read to know
    // the next design document
    let limit = match req.param("limit") {
        Some(v) => Some(
            v.parse::<u64>()
                .map_err(|_| qp(&format!("Invalid value for integer: \"{v}\"")))?,
        ),
        None => match body.get("limit") {
            None => None,
            Some(JValue::Int(n)) if *n >= 0 => Some(*n as u64),
            Some(JValue::UInt(n)) => Some(*n),
            Some(_) => return Err(qp("Invalid value for integer: limit")),
        },
    };
    let page = limit.unwrap_or(u64::MAX).min(max);
    let mut sub = req.clone();
    sub.query.retain(|(k, _)| k != "limit" && k != "include_docs");
    sub.query.push(("limit".into(), (page + 1).to_string()));
    sub.query.push(("include_docs".into(), "true".into()));
    let (total, mut rows) = crate::api::design_docs_rows(h, &sub)?;
    let mut bookmark = JValue::Null;
    if rows.len() as u64 > page {
        if limit.unwrap_or(u64::MAX) > max {
            return Err(ApiError::bad_request("too_many_design_docs"));
        }
        let next = rows.split_off(page as usize);
        if !keyed {
            bookmark = s(&next[0].0);
        }
    }
    let descending = match req.flag("descending")? {
        Some(d) => d,
        None => matches!(body.get("descending"), Some(JValue::Bool(true))),
    };
    let mut views = Vec::new();
    let mut search = Vec::new();
    let mut nouveau = Vec::new();
    let mut ids: Vec<(String, Object)> = rows.into_iter().filter_map(|(id, d)| d.map(|d| (id, d))).collect();
    // each list in id order (reversed when descending), as fabric_index_info orders them
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    for (id, d) in &ids {
        if want[0] {
            if let Ok(Some(ix)) = fairdb_views::ViewIndex::from_ddoc_in(id, d, h.db.is_partitioned()) {
                let mut names: Vec<JValue> = ix.views.iter().map(|v| s(&v.name)).collect();
                names.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                let entry = match fairdb_views::info_shards(&ix, h.db.shards()) {
                    Ok(info) => obj(vec![
                        ("ddoc", s(id)),
                        ("views", JValue::Array(names)),
                        ("ok", JValue::Bool(true)),
                        ("info", info),
                    ]),
                    Err(e) => {
                        let e = crate::views::view_error(e);
                        obj(vec![
                            ("ddoc", s(id)),
                            ("views", JValue::Array(names)),
                            ("ok", JValue::Bool(false)),
                            ("error", s(&e.error)),
                            ("reason", s(&e.reason)),
                        ])
                    }
                };
                views.push(entry);
            }
        }
        for (on, flavor, list) in [
            (want[1], Flavor::Search, &mut search),
            (want[2], Flavor::Nouveau, &mut nouveau),
        ] {
            if !on {
                continue;
            }
            for def in SearchDef::all(id, d, flavor) {
                let entry = match info_of(h, &def) {
                    Ok(info) => obj(vec![
                        ("ddoc", s(id)),
                        ("name", s(&def.name)),
                        ("ok", JValue::Bool(true)),
                        ("info", info),
                    ]),
                    Err(e) => obj(vec![
                        ("ddoc", s(id)),
                        ("name", s(&def.name)),
                        ("ok", JValue::Bool(false)),
                        ("error", s(&e.error)),
                        ("reason", s(&e.reason)),
                    ]),
                };
                list.push(entry);
            }
        }
    }
    if descending {
        views.reverse();
        search.reverse();
        nouveau.reverse();
    }
    Ok(json(
        200,
        &obj(vec![
            ("total_rows", JValue::UInt(total)),
            ("bookmark", bookmark),
            ("view_indexes", JValue::Array(views)),
            ("search_indexes", JValue::Array(search)),
            ("nouveau_indexes", JValue::Array(nouveau)),
        ]),
    ))
}

/// `GET|POST /_search_analyze` and `POST /_nouveau_analyze`.
pub fn analyze_req(flavor: Flavor, req: &Req) -> ApiResult {
    let (analyzer, text) = match req.method {
        Method::POST => {
            let o = req.json_object()?;
            (o.get("analyzer").cloned(), o.get("text").cloned())
        }
        Method::GET if flavor == Flavor::Search => (req.param("analyzer").map(s), req.param("text").map(s)),
        _ => {
            return Err(ApiError::method_not_allowed(match flavor {
                Flavor::Search => "GET,POST",
                Flavor::Nouveau => "POST",
            }))
        }
    };
    let analyzer = analyzer.ok_or_else(|| ApiError::bad_request("analyzer parameter is mandatory"))?;
    let text = match text {
        Some(JValue::Str(t)) => t.to_string(),
        Some(_) => return Err(ApiError::bad_request("text parameter must be a string")),
        None => return Err(ApiError::bad_request("text parameter is mandatory")),
    };
    let terms = fairdb_search::analyzer::analyze(&analyzer, &text, flavor).map_err(search_error)?;
    Ok(json(
        200,
        &obj(vec![("tokens", JValue::Array(terms.into_iter().map(s).collect()))]),
    ))
}
