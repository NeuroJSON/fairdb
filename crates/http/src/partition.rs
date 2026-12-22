//! Partitioned databases over HTTP (`chttpd_db:handle_partition_req/2`).
//!
//! - `PUT /{db}?partitioned=true` makes one (not a system database); `GET /{db}` shows
//!   `props.partitioned`.
//! - `GET /{db}/_partition/{p}`: the partition's counts and sizes.
//! - `/{db}/_partition/{p}/_all_docs`, `_find`, `_explain` and
//!   `_design/{d}/_view|_search|_nouveau/...` are those requests with `partition={p}`, which
//!   each reads: `_all_docs` reads the partition's range of ids (`p:` to `p;`, as a folder's),
//!   a partitioned view or Mango index its partition's rows, a search its partition's hits;
//!   `_partition/{p}/_tree/...` is a folder tree within the partition (paths under `p:`).
//!
//! In a partitioned database, design documents and Mango indexes are partitioned unless
//! their `options.partitioned` (or the index's `partitioned`) is false: a partitioned one
//! answers partition queries only, a global one global queries only.

use axum::http::Method;
use fairdb_jvalue::JValue;

use crate::couch::{Couch, DbHandle};
use crate::util::{json, obj, s, ApiError, ApiResult, Req};

/// An error of the db crate's partition rules as the API gives it.
fn api(e: fairdb_db::Error) -> ApiError {
    e.into()
}

/// `[couchdb] max_partition_size`: 10 GiB unless set (0: no limit), as CouchDB's.
pub(crate) fn max_size(couch: &Couch) -> u64 {
    crate::node::setting(couch, "couchdb", "max_partition_size")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(10 << 30)
}

/// An id a partitioned database takes (`partition:rest`, or a reserved one), checked
/// before a write so that a bad one fails the whole request, as CouchDB's.
pub(crate) fn check_id(h: &DbHandle, id: &str) -> Result<(), ApiError> {
    if h.db.is_partitioned() {
        fairdb_db::validate_doc_id(id)?;
        fairdb_db::partition::validate_partitioned_id(id)?;
    }
    Ok(())
}

/// `?partitioned=` of `PUT /{db}`.
pub(crate) fn create_param(req: &Req) -> Result<bool, ApiError> {
    match req.param("partitioned") {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ApiError::bad_request("Invalid `partitioned` parameter")),
    }
}

/// The partition a query is limited to (`partition=`, which `/_partition/{p}/...` sets),
/// checked; an error on a database that is not partitioned.
pub(crate) fn param(h: &DbHandle, req: &Req) -> Result<Option<String>, ApiError> {
    let Some(p) = req.param("partition") else {
        return Ok(None);
    };
    fairdb_db::partition::validate_partition(p).map_err(api)?;
    if !h.db.is_partitioned() {
        return Err(ApiError::bad_request(
            "`partition` parameter is not supported on this db",
        ));
    }
    Ok(Some(p.to_string()))
}

/// The most rows a query may ask for (`couch_mrview_util:apply_limit/2`):
/// `[query_server_config] partition_query_limit` for a partition query, `query_limit` for
/// another (no limit by default). A query that gives none gets the most; one that asks for
/// more is refused.
pub(crate) fn limit(couch: Option<&Couch>, partitioned: bool, asked: Option<u64>) -> Result<Option<u64>, ApiError> {
    let key = if partitioned {
        "partition_query_limit"
    } else {
        "query_limit"
    };
    let max = couch
        .and_then(|c| crate::node::setting(c, "query_server_config", key))
        .and_then(|v| v.trim().parse::<u64>().ok());
    match (max, asked) {
        (Some(m), Some(a)) if a > m => Err(ApiError::new(
            400,
            "query_parse_error",
            format!("Limit is too large, must not exceed {m}"),
        )),
        (Some(m), None) => Ok(Some(m)),
        _ => Ok(asked),
    }
}

/// `/{db}/_partition[/{p}[/...]]`: the info of a partition, or a request limited to it,
/// answered as the request without the prefix and with `partition={p}`.
pub(crate) fn partition_req(couch: &Couch, req: Req) -> ApiResult {
    let db = req.path[0].clone();
    match req.path.len() {
        2 => Err(ApiError::bad_request("invalid_partition_req")),
        3 => {
            let p = req.path[2].clone();
            if req.method == Method::POST && p.starts_with('_') {
                return Err(api(fairdb_db::partition::validate_partition(&p).unwrap_err()));
            }
            if !matches!(req.method, Method::GET | Method::HEAD) {
                return Err(ApiError::method_not_allowed("GET"));
            }
            fairdb_db::partition::validate_partition(&p).map_err(api)?;
            let h = couch.get_db(&db)?;
            crate::access::check_member(couch, &h, &req)?;
            if !h.db.is_partitioned() {
                return Err(ApiError::bad_request("database is not partitioned"));
            }
            let i = h.db.partition_info(&p)?;
            Ok(json(
                200,
                &obj(vec![
                    ("db_name", s(&db)),
                    (
                        "sizes",
                        obj(vec![
                            ("active", JValue::UInt(i.active)),
                            ("external", JValue::UInt(i.external)),
                        ]),
                    ),
                    ("partition", s(&p)),
                    ("doc_count", JValue::UInt(i.doc_count)),
                    ("doc_del_count", JValue::UInt(i.doc_del_count)),
                ]),
            ))
        }
        _ => {
            let h = couch.get_db(&db)?;
            if !h.db.is_partitioned() {
                return Err(ApiError::bad_request("database is not partitioned"));
            }
            let p = req.path[2].clone();
            fairdb_db::partition::validate_partition(&p).map_err(api)?;
            if req.param("partition").is_some_and(|q| q != p) {
                return Err(ApiError::bad_request(
                    "Conflicting value for `partition` in query string",
                ));
            }
            let rest: Vec<String> = req.path[3..].to_vec();
            let ok = match rest.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["_all_docs"] | ["_find"] | ["_explain"] | ["_tree", ..] => true,
                ["_design", _, op, ..] => op.starts_with('_'),
                _ => false,
            };
            if !ok {
                return Err(ApiError::not_found("missing"));
            }
            let mut sub = req;
            sub.path = std::iter::once(db).chain(rest).collect();
            sub.query.retain(|(k, _)| k != "partition");
            sub.query.push(("partition".into(), p));
            crate::api::dispatch(couch, sub)
        }
    }
}
