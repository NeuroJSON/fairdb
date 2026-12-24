//! Node endpoints: `/_node/{node}/_config` (`chttpd_node`), `_stats`, `_system`,
//! `/_membership`, and `/_dbs_info`.
//!
//! The configuration is the server's settings as ini sections, plus whatever has been PUT
//! since; values that the server reads at startup only take effect on a restart.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::http::Method;
use fairdb_jvalue::{JValue, Object};

use crate::access;
use crate::api::db_info;
use crate::couch::Couch;
use crate::util::{json, obj, s, ApiError, ApiResult, Req};

/// The default node name.
pub const NODE: &str = "fairdb@localhost";

/// Sections of key/value settings.
pub type Ini = BTreeMap<String, BTreeMap<String, String>>;

/// The settings a server starts with, as CouchDB's ini sections show them.
pub fn initial(couch: &Couch) -> Ini {
    let c = &couch.config;
    let mut ini = Ini::new();
    let mut set = |sec: &str, k: &str, v: String| {
        ini.entry(sec.to_string()).or_default().insert(k.to_string(), v);
    };
    set("chttpd_auth", "timeout", "600".into());
    set("chttpd_auth", "authentication_db", "_users".into());
    set("couch_httpd_auth", "authentication_db", "_users".into());
    for (sec, k, v) in &c.ini {
        if sec != "admins" {
            set(sec, k, v.clone());
        }
    }
    set("couchdb", "max_document_size", c.max_document_size.to_string());
    set("couchdb", "uuid", couch.uuid.clone());
    set("couchdb", "default_security", c.default_security.clone());
    if let Some(d) = &c.data_dir {
        set("couchdb", "database_dir", d.display().to_string());
    }
    set("chttpd", "port", c.port.to_string());
    set("chttpd", "bind_address", c.bind_address.clone());
    set("chttpd", "max_http_request_size", c.max_http_request_size.to_string());
    set("chttpd", "require_valid_user", c.require_valid_user.to_string());
    set("chttpd_auth", "iterations", c.iterations.to_string());
    set("chttpd_auth", "public_fields", c.public_fields.join(", "));
    if !c.ini.iter().any(|(s, k, _)| s == "log" && k == "level") {
        set("log", "level", "notice".into());
    }
    for (name, pw) in &c.admins {
        // as CouchDB shows them once hashed: never the clear text
        let shown = if pw.starts_with("-pbkdf2") || pw.starts_with("-hashed-") {
            pw.clone()
        } else {
            "-hashed-".into()
        };
        set("admins", name, shown);
    }
    ini
}

/// The runtime configuration.
pub struct NodeConfig(pub Mutex<Option<Ini>>, pub std::sync::RwLock<Option<Arc<Hot>>>);

impl NodeConfig {
    pub fn new() -> NodeConfig {
        NodeConfig(Mutex::new(None), std::sync::RwLock::new(None))
    }
}

impl Default for NodeConfig {
    fn default() -> Self {
        NodeConfig::new()
    }
}

/// The settings every request reads, made again only after the configuration changes.
pub struct Hot {
    /// `[chttpd] decode_plus_to_space` (true).
    pub decode_plus: bool,
    /// `[chttpd] max_http_request_size`, when set at runtime.
    pub max_request: Option<usize>,
    /// `[chttpd] max_http_request_size`, when it was set: the most any request may be, one
    /// stored as it comes too.
    pub request_limit: Option<u64>,
    /// `[couchdb] max_attachment_size`.
    pub max_attachment: u64,
    /// `[chttpd] max_request_memory`: what request bodies may hold together.
    pub request_memory: u64,
    /// `[chttpd] body_timeout`: how long a body may make no progress.
    pub body_timeout: std::time::Duration,
    /// `[chttpd] allow_jsonp` (false).
    pub allow_jsonp: bool,
    /// The authentication database.
    pub users_db: String,
    /// Any admin: else admin party.
    pub has_admins: bool,
}

/// The settings changed: the hot ones are made again when next read.
fn invalidate(couch: &Couch) {
    *couch.node_config.1.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// A setting of this section changed.
fn changed(couch: &Couch, section: &str) {
    invalidate(couch);
    if section == "fairdb" {
        configure_cache(|k| setting(couch, "fairdb", k));
    }
    if section == "log" {
        let level = setting(couch, "log", "level");
        fairdb_log::set_level(
            level
                .and_then(|l| fairdb_log::Level::parse(&l))
                .unwrap_or(fairdb_log::Level::Notice),
        );
    }
}

/// The page cache's budget, by `[fairdb] cache_size` (an eighth of the process's memory, at
/// most 1 GiB) and `cache_size_per_file` (64 MiB), for the files opened from now on.
pub(crate) fn configure_cache(get: impl Fn(&str) -> Option<String>) {
    use fairdb_storage::cache;
    let total = cache::DEFAULT_TOTAL as u64;
    let total = process_memory_limit().map_or(total, |l| (l / 8).min(total));
    let bytes =
        |k: &str, default: u64| usize::try_from(memory_setting(get(k).as_deref(), default)).unwrap_or(usize::MAX);
    cache::configure(
        bytes("cache_size", total),
        bytes("cache_size_per_file", cache::DEFAULT_PER_FILE as u64),
    );
}

/// The current [`Hot`] settings.
pub fn hot(couch: &Couch) -> Arc<Hot> {
    if let Some(h) = couch.node_config.1.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return h.clone();
    }
    let h = with_ini(couch, |ini| {
        let get = |s: &str, k: &str| ini.get(s).and_then(|m| m.get(k)).cloned();
        let flag = |s: &str, k: &str, d: bool| match get(s, k).as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => d,
        };
        let request_limit = get("chttpd", "max_http_request_size")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|n| *n != crate::couch::MAX_REQUEST as u64);
        Arc::new(Hot {
            request_limit,
            // (1 GiB, as CouchDB's; or more, when requests may be: as large as they could be
            // before there was this setting)
            max_attachment: match get("couchdb", "max_attachment_size").as_deref().map(str::trim) {
                Some("infinity") => u64::MAX,
                v => v
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| request_limit.unwrap_or(0).max(1 << 30)),
            },
            decode_plus: flag("chttpd", "decode_plus_to_space", true),
            max_request: get("chttpd", "max_http_request_size").and_then(|v| v.parse().ok()),
            request_memory: memory_setting(
                get("chttpd", "max_request_memory").as_deref(),
                process_memory_limit().map_or(1 << 30, |l| (l / 4).min(2 << 30)),
            ),
            body_timeout: std::time::Duration::from_secs(
                get("chttpd", "body_timeout")
                    .and_then(|v| v.trim().parse().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or(60),
            ),
            allow_jsonp: flag("chttpd", "allow_jsonp", false),
            users_db: get("chttpd_auth", "authentication_db")
                .or_else(|| get("couch_httpd_auth", "authentication_db"))
                .unwrap_or_else(|| fairdb_auth::users::DB.to_string()),
            has_admins: ini.get("admins").is_some_and(|m| !m.is_empty()),
        })
    });
    *couch.node_config.1.write().unwrap_or_else(|e| e.into_inner()) = Some(h.clone());
    h
}

fn with_ini<T>(couch: &Couch, f: impl FnOnce(&mut Ini) -> T) -> T {
    let mut g = couch.node_config.0.lock().expect("config lock");
    if g.is_none() {
        *g = Some(initial(couch));
    }
    f(g.as_mut().expect("set"))
}

/// A runtime setting (`/_node/_local/_config/{section}/{key}`).
pub fn setting(couch: &Couch, section: &str, key: &str) -> Option<String> {
    with_ini(couch, |ini| ini.get(section).and_then(|m| m.get(key)).cloned())
}

/// What `[admins]` holds for a name now: `None` when it is not an admin (never was, or deleted
/// since); the startup entry when the listing only shows `-hashed-` for it.
pub fn admin_entry(couch: &Couch, name: &str) -> Option<String> {
    let v = setting(couch, "admins", name)?;
    if v == "-hashed-" {
        return couch
            .config
            .admins
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| p.clone());
    }
    Some(v)
}

/// Whether there is any admin (else "admin party").
pub fn has_admins(couch: &Couch) -> bool {
    hot(couch).has_admins
}

/// Sections the HTTP API may not change (`couch_util:check_config_blacklist/1`).
const READ_ONLY: [&str; 10] = [
    "daemons",
    "external",
    "httpd_design_handlers",
    "httpd_db_handlers",
    "httpd_global_handlers",
    "native_query_servers",
    "os_daemons",
    "query_servers",
    "feature_flags",
    // where on the machine files are written
    "backup",
];

fn section_json(sec: &BTreeMap<String, String>) -> JValue {
    let mut o = Object::new();
    for (k, v) in sec {
        o.insert(k.as_str().into(), s(v));
    }
    JValue::Object(o)
}

/// `/_node/{node}/...`.
pub fn node(couch: &Couch, rest: &[&str], req: &Req) -> ApiResult {
    let Some((name, rest)) = rest.split_first() else {
        return Err(ApiError::not_found("missing node name"));
    };
    let node_name = couch.config.node_name.as_str();
    if *name != "_local" && *name != node_name {
        return Err(ApiError::not_found(format!("Node `{name}` does not exist")));
    }
    if rest.is_empty() {
        return Ok(json(200, &obj(vec![("name", s(node_name))])));
    }
    access::check_server_admin(req)?;
    match rest {
        ["_config", path @ ..] => config(couch, path, req),
        ["_smoosh", "status"] => Ok(json(200, &couch.smoosh.status(couch).into())),
        // couch_stats_httpd:extract_path/2: a path into the statistics, null past the end
        ["_stats", path @ ..] => {
            let mut v = crate::stats::to_json(couch);
            for k in path {
                v = v.get(k).cloned().unwrap_or(JValue::Null);
            }
            Ok(json(200, &v))
        }
        ["_prometheus"] => {
            let mut r = axum::response::Response::new(axum::body::Body::from(crate::stats::to_prometheus(couch)));
            r.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("text/plain; version=2.0"),
            );
            Ok(r)
        }
        ["_system"] => Ok(json(
            200,
            &obj(vec![
                ("uptime", JValue::Int(couch.uptime() as i64)),
                ("process_count", JValue::Int(1)),
                ("message_queues", obj(vec![])),
            ]),
        )),
        // chttpd_node: the versions of what runs JavaScript (and, here, no Erlang)
        ["_versions"] => Ok(json(
            200,
            &obj(vec![
                (
                    "javascript_engine",
                    obj(vec![("name", s("quickjs")), ("version", s("2024-01-13"))]),
                ),
                (
                    "collation_driver",
                    obj(vec![("name", s("icu4x")), ("library_version", s("2"))]),
                ),
            ]),
        )),
        ["_dbs", rest @ ..] => crate::shardmap::dbs_req(couch, rest, req),
        ["_restart"] => Err(ApiError::new(
            501,
            "not_implemented",
            "FairDB restarts by its process manager",
        )),
        _ => Err(ApiError::not_found("unknown node endpoint")),
    }
}

/// Saves a change to the configuration file, unless the request says not to
/// (`X-Couch-Persist: false`, as CouchDB's).
fn persist(couch: &Couch, req: Option<&Req>, sec: &str, key: &str, value: Option<&str>) -> Result<(), ApiError> {
    // a line break would write lines of its own into the file: settings of any section, those
    // that cannot be changed over HTTP too
    if [sec, key, value.unwrap_or_default()]
        .iter()
        .any(|t| t.contains(['\n', '\r']))
    {
        return Err(ApiError::bad_request("a setting cannot have line breaks"));
    }
    let Some(path) = &couch.config.config_file else {
        return Ok(());
    };
    if req
        .and_then(|r| r.header("x-couch-persist"))
        .is_some_and(|v| v.trim() == "false")
    {
        return Ok(());
    }
    crate::inifile::save(path, sec, key, value)
        .map_err(|e| ApiError::new(500, "config_error", format!("cannot save {}: {e}", path.display())))
}

fn config(couch: &Couch, path: &[&str], req: &Req) -> ApiResult {
    match (req.method.clone(), path) {
        (Method::POST, ["_reload"]) => Ok(json(200, &obj(vec![("ok", JValue::Bool(true))]))),
        (_, ["_reload"]) => Err(ApiError::method_not_allowed("POST")),
        (Method::GET | Method::HEAD, []) => with_ini(couch, |ini| {
            let mut o = Object::new();
            for (k, sec) in ini.iter() {
                o.insert(k.as_str().into(), section_json(sec));
            }
            Ok(json(200, &JValue::Object(o)))
        }),
        (Method::GET | Method::HEAD, [sec]) => with_ini(couch, |ini| {
            Ok(json(200, &ini.get(*sec).map_or_else(|| obj(vec![]), section_json)))
        }),
        (Method::GET | Method::HEAD, [sec, key]) => {
            with_ini(couch, |ini| match ini.get(*sec).and_then(|m| m.get(*key)) {
                Some(v) => Ok(json(200, &s(v))),
                None => Err(ApiError::not_found("unknown_config_value")),
            })
        }
        (Method::PUT | Method::DELETE, [sec, _]) if READ_ONLY.contains(sec) => Err(ApiError::new(
            403,
            "forbidden",
            "Config section blacklisted for modification over HTTP API.",
        )),
        // where the log goes is not an admin's to say from afar: it would name files the server
        // writes, and end the audit trail
        (Method::PUT | Method::DELETE, ["log", key]) if *key != "level" => Err(ApiError::new(
            403,
            "forbidden",
            "Of [log], only the level can be changed over HTTP: the rest is read from the settings files at start.",
        )),
        (Method::PUT, ["log", _])
            if req
                .json_body()?
                .as_str()
                .is_none_or(|l| fairdb_log::Level::parse(l).is_none()) =>
        {
            Err(ApiError::bad_request("no such log level"))
        }
        (Method::PUT, [sec, key]) => {
            let JValue::Str(v) = req.json_body()? else {
                return Err(ApiError::bad_request("a JSON string expected"));
            };
            // admins' passwords are kept hashed (couch_passwords via config's sensitive set)
            let v: Box<str> = if *sec == "admins" && !v.starts_with("-pbkdf2") && !v.starts_with("-hashed-") {
                fairdb_auth::password::hash_admin(v.trim(), couch.iterations()).into()
            } else {
                v.trim().into()
            };
            persist(couch, Some(req), sec, key, Some(&v))?;
            let old = with_ini(couch, |ini| {
                ini.entry(sec.to_string())
                    .or_default()
                    .insert(key.to_string(), v.to_string())
            });
            changed(couch, sec);
            Ok(json(200, &s(old.unwrap_or_default())))
        }
        (Method::DELETE, [sec, key]) => {
            let old = with_ini(couch, |ini| ini.get_mut(*sec).and_then(|m| m.remove(*key)));
            if old.is_some() {
                persist(couch, Some(req), sec, key, None)?;
            }
            changed(couch, sec);
            match old {
                Some(v) => Ok(json(200, &s(v))),
                None => Err(ApiError::not_found("unknown_config_value")),
            }
        }
        _ => Err(ApiError::method_not_allowed("GET,PUT,DELETE")),
    }
}

/// `/_cluster_setup` (server admins), as CouchDB's setup app answers it: `GET` the state
/// (`single_node_enabled`/`_disabled` on a node of its own, `cluster_enabled`/`_finished`
/// with `[cluster] nodes`, `cluster_disabled` with no admin), `POST` an action:
/// `enable_single_node` and `finish_cluster` make the system databases (an admin given is
/// set); `enable_cluster` sets the admin given; the nodes themselves come from `[cluster]
/// nodes`, so `add_node` is refused.
pub fn cluster_setup(couch: &Couch, req: &Req) -> ApiResult {
    access::check_server_admin(req)?;
    let dbs_given = |v: Option<&JValue>| -> Vec<String> {
        match v {
            Some(JValue::Array(a)) => a.iter().filter_map(|d| d.as_str().map(String::from)).collect(),
            _ => vec!["_users".into(), "_replicator".into()],
        }
    };
    let have = |dbs: &[String]| dbs.iter().all(|d| couch.get_db(d).is_ok());
    let clustered = couch.cluster_nodes().len() > 1;
    match req.method {
        Method::GET => {
            let wanted = req.json_param("ensure_dbs_exist")?;
            let dbs = dbs_given(wanted.as_ref());
            let state = if setting(couch, "couchdb", "single_node").as_deref() == Some("true") {
                "single_node_enabled"
            } else if !clustered {
                if has_admins(couch) && have(&dbs) {
                    "single_node_enabled"
                } else {
                    "single_node_disabled"
                }
            } else if !has_admins(couch) {
                "cluster_disabled"
            } else if have(&dbs) {
                "cluster_finished"
            } else {
                "cluster_enabled"
            };
            Ok(json(200, &obj(vec![("state", s(state))])))
        }
        Method::POST => {
            let body = req.json_object()?;
            let get = |k: &str| body.get(k).and_then(JValue::as_str);
            let set_admin = || {
                if let (Some(u), Some(p)) = (get("username"), get("password")) {
                    let hashed = fairdb_auth::password::hash_admin(p, couch.iterations());
                    // (a failure to save leaves the admin for this run only)
                    if let Err(e) = persist(couch, None, "admins", u, Some(&hashed)) {
                        fairdb_log::error!("cannot save the admin {u}: {}", e.reason);
                    }
                    with_ini(couch, |ini| {
                        ini.entry("admins".into()).or_default().insert(u.into(), hashed);
                    });
                    invalidate(couch);
                }
            };
            let make_dbs = |dbs: &[String]| -> Result<(), ApiError> {
                for d in dbs {
                    if couch.get_db(d).is_err() {
                        couch.create_db(d)?;
                    }
                }
                Ok(())
            };
            let bad = |m: &str| Err(ApiError::bad_request(m.to_string()));
            match get("action").unwrap_or("missing") {
                "enable_single_node" => {
                    set_admin();
                    make_dbs(&dbs_given(body.get("ensure_dbs_exist")))?;
                }
                "enable_cluster" => {
                    if clustered && has_admins(couch) {
                        return bad("Cluster is already enabled");
                    }
                    set_admin();
                }
                "finish_cluster" => {
                    let dbs = dbs_given(body.get("ensure_dbs_exist"));
                    if clustered && have(&dbs) {
                        return bad("Cluster is already finished");
                    }
                    make_dbs(&dbs)?;
                }
                "add_node" => return bad("FairDB's nodes are those of `[cluster] nodes` on every node"),
                "receive_cookie" => {}
                other => return bad(&format!("Invalid Action'{other}'")),
            }
            Ok(json(201, &obj(vec![("ok", JValue::Bool(true))])))
        }
        _ => Err(ApiError::method_not_allowed("GET,POST")),
    }
}

/// `/_membership`.
pub fn membership(couch: &Couch, req: &Req) -> ApiResult {
    access::check_server_admin(req)?;
    let nodes = || JValue::Array(vec![s(&couch.config.node_name)]);
    Ok(json(
        200,
        &obj(vec![("all_nodes", nodes()), ("cluster_nodes", nodes())]),
    ))
}

/// The database names `_all_dbs` and `GET _dbs_info` list: `startkey`/`endkey` (and the
/// `start_key`/`end_key` spellings, JSON strings, end inclusive), `descending`, `skip`, `limit`.
pub fn list_dbs(couch: &Couch, req: &Req) -> Result<Vec<String>, ApiError> {
    let key = |a: &str, b: &str| -> Result<Option<String>, ApiError> {
        let v = match req.json_param(a)? {
            Some(v) => Some(v),
            None => req.json_param(b)?,
        };
        Ok(v.and_then(|v| v.as_str().map(String::from)))
    };
    let (start, end) = (key("startkey", "start_key")?, key("endkey", "end_key")?);
    let descending = req.flag_or("descending", false)?;
    let mut all = couch.all_dbs();
    if descending {
        all.reverse();
    }
    let skip = req.uint("skip")?.unwrap_or(0) as usize;
    let limit = req.uint("limit")?.map_or(usize::MAX, |l| l as usize);
    Ok(all
        .into_iter()
        .filter(|n| {
            let after_start = start
                .as_deref()
                .is_none_or(|k| if descending { n.as_str() <= k } else { n.as_str() >= k });
            let before_end = end
                .as_deref()
                .is_none_or(|k| if descending { n.as_str() >= k } else { n.as_str() <= k });
            after_start && before_end
        })
        .skip(skip)
        .take(limit)
        .collect())
}

/// `GET /_dbs_info` (every database) and `POST /_dbs_info` (`{"keys": [...]}`).
pub fn dbs_info(couch: &Couch, req: &Req) -> ApiResult {
    access::check_server_admin(req)?;
    let names: Vec<String> = match req.method {
        Method::GET | Method::HEAD => list_dbs(couch, req)?,
        Method::POST => {
            let body = req.json_object()?;
            let Some(JValue::Array(keys)) = body.get("keys") else {
                return Err(ApiError::bad_request("`keys` member must exist."));
            };
            if keys.len() > 100 {
                return Err(ApiError::bad_request("`keys` member exceeds limit of 100"));
            }
            keys.iter().filter_map(|k| k.as_str().map(String::from)).collect()
        }
        _ => return Err(ApiError::method_not_allowed("GET,HEAD,POST")),
    };
    let mut out = Vec::with_capacity(names.len());
    for n in names {
        let row = match couch.get_db(&n).and_then(|h| db_info(couch, &h)) {
            Ok(info) => obj(vec![("key", s(&n)), ("info", info)]),
            Err(_) => obj(vec![("key", s(&n)), ("error", s("not_found"))]),
        };
        out.push(row);
    }
    Ok(json(200, &JValue::Array(out)))
}

/// The most memory this process may use: the least of its cgroup's limit (in a container),
/// its address-space and data-size limits (`ulimit -v`, `-d`) and the machine's memory; read
/// once. `None` where none of them can be read (not Linux).
pub fn process_memory_limit() -> Option<u64> {
    static LIMIT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let read = |p: &str| std::fs::read_to_string(p).ok();
        let mut found: Vec<u64> = Vec::new();
        // cgroup v2, then v1 ("max", or v1's near-u64::MAX, is no limit)
        for p in cgroup_files(&read("/proc/self/cgroup").unwrap_or_default()) {
            if let Some(n) = read(&p).and_then(|s| s.trim().parse::<u64>().ok()) {
                if n < 1 << 60 {
                    found.push(n);
                }
            }
        }
        if let Some(limits) = read("/proc/self/limits") {
            found.extend(memory_rlimits(&limits));
        }
        if let Some(info) = read("/proc/meminfo") {
            found.extend(mem_total(&info));
        }
        found.into_iter().min()
    })
}

/// The soft address-space and data-size limits in `/proc/self/limits`, in bytes.
fn memory_rlimits(limits: &str) -> Vec<u64> {
    limits
        .lines()
        .filter(|l| l.starts_with("Max address space") || l.starts_with("Max data size"))
        .filter_map(|l| l.split_whitespace().nth(3)?.parse::<u64>().ok())
        .collect()
}

/// `MemTotal` of `/proc/meminfo`, in bytes.
fn mem_total(info: &str) -> Option<u64> {
    let l = info.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = l.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb.saturating_mul(1024))
}

/// The files with the memory limits of a process's cgroup and of those it is in, by its
/// `/proc/self/cgroup` (a service's `MemoryMax=` is its own cgroup's; in a container the
/// group is the root one).
fn cgroup_files(groups: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut up = |base: &str, path: &str, file: &str| {
        let mut p = path.trim_end_matches('/');
        loop {
            out.push(format!("{base}{p}/{file}"));
            match p.rfind('/') {
                Some(i) => p = &p[..i],
                None => break,
            }
        }
    };
    let (mut v2, mut v1) = ("/", "/");
    for l in groups.lines() {
        let mut f = l.splitn(3, ':');
        let (Some(id), Some(kinds), Some(path)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if id == "0" && kinds.is_empty() {
            v2 = path;
        } else if kinds.split(',').any(|k| k == "memory") {
            v1 = path;
        }
    }
    up("/sys/fs/cgroup", v2, "memory.max");
    up("/sys/fs/cgroup/memory", v1, "memory.limit_in_bytes");
    out
}

/// A memory setting: bytes, or `N%` of the process's memory limit (as is when that cannot
/// be read: then `default`).
pub fn memory_setting(value: Option<&str>, default: u64) -> u64 {
    let limit = process_memory_limit();
    match value.map(str::trim) {
        Some(v) if v.ends_with('%') => match (v[..v.len() - 1].trim().parse::<f64>(), limit) {
            (Ok(p), Some(l)) if p > 0.0 => ((l as f64) * p.min(100.0) / 100.0) as u64,
            _ => default,
        },
        Some(v) => v.parse().unwrap_or(default),
        None => default,
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn cgroups() {
        assert_eq!(
            cgroup_files("0::/system.slice/fairdb.service\n"),
            [
                "/sys/fs/cgroup/system.slice/fairdb.service/memory.max",
                "/sys/fs/cgroup/system.slice/memory.max",
                "/sys/fs/cgroup/memory.max",
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            ]
        );
        assert_eq!(
            cgroup_files("5:cpu,memory:/a\n0::/\n"),
            [
                "/sys/fs/cgroup/memory.max",
                "/sys/fs/cgroup/memory/a/memory.limit_in_bytes",
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            ]
        );
    }

    #[test]
    fn limits_parsed() {
        let limits = "Limit                     Soft Limit           Hard Limit           Units     \n\
                      Max data size             8589934592           unlimited            bytes     \n\
                      Max address space         unlimited            unlimited            bytes     \n";
        assert_eq!(memory_rlimits(limits), vec![8_589_934_592]);
        assert_eq!(
            mem_total("MemTotal:       31935204 kB\nMemFree: 1 kB\n"),
            Some(31_935_204 * 1024)
        );
        assert_eq!(mem_total("nothing"), None);
        assert_eq!(memory_setting(Some("12345"), 7), 12345);
        assert_eq!(memory_setting(Some("bad"), 7), 7);
        assert_eq!(memory_setting(None, 7), 7);
        if let Some(l) = process_memory_limit() {
            assert_eq!(memory_setting(Some("50%"), 7), l / 2);
            assert_eq!(memory_setting(Some("100 %"), 7), l);
        } else {
            assert_eq!(memory_setting(Some("50%"), 7), 7);
        }
        assert_eq!(memory_setting(Some("0%"), 7), 7);
    }
}
