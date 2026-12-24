//! The server state: configuration, the open databases, and database names and files.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fairdb_changes::Notifier;
use fairdb_db::{Database, Doc};
use fairdb_jvalue::JValue;

use crate::ApiError;

/// Server settings (CouchDB's ini sections, the parts used so far).
#[derive(Clone, Debug)]
pub struct Config {
    /// Where database files live; `None` keeps everything in memory (tests).
    pub data_dir: Option<PathBuf>,
    /// Server admins (`[admins]`). Empty: no authentication ("admin party").
    pub admins: Vec<(String, String)>,
    /// `[couchdb] max_document_size`, bytes of JSON.
    pub max_document_size: usize,
    /// `[chttpd] max_http_request_size`.
    pub max_http_request_size: usize,
    /// Log each request (method, path, status, time) to stderr.
    pub log_requests: bool,
    /// `[chttpd_auth] iterations`: pbkdf2 rounds for new `_users` passwords.
    pub iterations: u64,
    /// `[chttpd_auth] public_fields`: user document fields everyone may read.
    pub public_fields: Vec<String>,
    /// `[chttpd] require_valid_user`: refuse anonymous requests (but `/_session`, `/_up`).
    pub require_valid_user: bool,
    /// `[couchdb] default_security`: `admin_only`, or `everyone`/`admin_local` for new
    /// databases open to all.
    pub default_security: String,
    /// `[chttpd] port` and `bind_address`, as the server listens.
    pub port: u16,
    pub bind_address: String,
    /// This node's name in `/_membership` and `/_node/{name}` (`[couchdb] node_name`; CouchDB
    /// takes it from vm.args).
    pub node_name: String,
    /// Every `(section, key, value)` the ini files gave, in order: the runtime configuration
    /// starts from them (the fields above win where they say otherwise).
    pub ini: Vec<(String, String, String)>,
    /// Where `/_node/_local/_config` changes are saved (`<data dir>/local.ini`); `None` keeps
    /// them in memory only.
    pub config_file: Option<PathBuf>,
}

/// `[chttpd] max_http_request_size` when it is not set: of the requests kept in memory.
pub const MAX_REQUEST: usize = 256 << 20;

impl Default for Config {
    fn default() -> Self {
        Config {
            data_dir: None,
            admins: Vec::new(),
            max_document_size: 8_000_000,
            max_http_request_size: MAX_REQUEST,
            log_requests: false,
            iterations: fairdb_auth::password::DEFAULT_ITERATIONS,
            public_fields: Vec::new(),
            require_valid_user: false,
            node_name: crate::node::NODE.to_string(),
            default_security: "admin_only".into(),
            port: 5984,
            bind_address: "127.0.0.1".into(),
            ini: Vec::new(),
            config_file: None,
        }
    }
}

/// An open database and its change notifier.
pub struct DbHandle {
    /// The database, of one shard or several.
    pub db: fairdb_fabric::Db,
    pub notifier: Notifier,
    /// A `_compact` runs (`compact_running` in the database's info).
    pub(crate) compacting: std::sync::atomic::AtomicBool,
    /// What was read from the design documents (parsed indexes), by purpose, with the
    /// design key it was read at.
    design_cache: std::sync::Mutex<DesignCache>,
    name: String,
    couch: std::sync::Weak<Couch>,
    /// The shard map it was opened with (none for a database of one file): a change of the
    /// map makes it open again.
    pub(crate) map: Option<crate::shardmap::ShardMap>,
    /// When it was last asked for, in ms since the server started.
    used: AtomicU64,
}

type DesignCache = std::collections::HashMap<String, (Vec<(u64, u64)>, Arc<dyn std::any::Any + Send + Sync>)>;

impl DbHandle {
    /// The server it belongs to (while it runs).
    pub(crate) fn couch(&self) -> Option<Arc<Couch>> {
        self.couch.upgrade()
    }

    /// What `make` reads from the design documents, kept until one of them changes (made
    /// anew each time while a shard copy is on another node).
    pub(crate) fn design_read<T: std::any::Any + Send + Sync>(
        &self,
        what: &str,
        make: impl FnOnce() -> Result<T, crate::util::ApiError>,
    ) -> Result<Arc<T>, crate::util::ApiError> {
        let Some(key) = self.db.design_key() else {
            return make().map(Arc::new);
        };
        let lock = || self.design_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((k, v)) = lock().get(what) {
            if *k == key {
                if let Ok(v) = v.clone().downcast::<T>() {
                    return Ok(v);
                }
            }
        }
        // read after the key: a change in between is seen by the next call
        let v = Arc::new(make()?);
        lock().insert(what.to_string(), (key, v.clone()));
        Ok(v)
    }

    /// The server this database belongs to, while it runs.
    pub(crate) fn server(&self) -> Option<Arc<Couch>> {
        self.couch.upgrade()
    }

    /// Announces a new update sequence to the database's feeds, and records the update for
    /// `/_db_updates`.
    pub fn notify(&self, seq: u64) {
        self.notifier.notify(seq);
        if let Some(c) = self.couch.upgrade() {
            c.db_event("updated", &self.name);
            c.smoosh.touch(&self.name);
            c.hooks.touch(&self.name);
        }
    }
}

/// The server.
pub struct Couch {
    pub config: Config,
    pub uuid: String,
    /// Signs session cookies (`[chttpd_auth] secret`).
    pub secret: String,
    dbs: OpenDbs,
    counter: AtomicU64,
    /// Passwords already checked: name -> (the stored hash checked against, sha256 of the
    /// password), so that pbkdf2 runs once per password (`couch_passwords_cache`).
    pub(crate) pw_cache: Mutex<HashMap<String, (String, [u8; 32])>>,
    pub(crate) uuid_state: crate::uuids::UuidState,
    /// Authentication failures by name, and since when (`couch_auth_lockout`).
    pub(crate) lockouts: Mutex<crate::lockout::Lockouts>,
    /// The validation functions of each database, with the design revisions they come from.
    pub(crate) vdus: Mutex<HashMap<String, (Vec<(String, String)>, Arc<Vec<(String, fairdb_jvalue::Object)>>)>>,
    /// The running replications.
    pub replicator: fairdb_replicator::Scheduler,
    /// This server, for tasks that outlive a request.
    pub(crate) me: std::sync::Weak<Couch>,
    /// `/_node/_local/_config` (made on first use).
    pub(crate) node_config: crate::node::NodeConfig,
    /// Database events for `/_db_updates`, not yet written.
    pub(crate) db_events: Arc<crate::db_updates::Events>,
    /// `_stats` and `_prometheus`.
    pub(crate) stats: crate::stats::Stats,
    /// Request bodies in memory.
    pub(crate) bodies: Arc<crate::body::InMemory>,
    /// Usage counts of databases, documents and attachments (FairDB).
    pub(crate) usage: Arc<crate::usage::Usage>,
    /// The shard map (`_dbs`), opened on first use.
    pub(crate) shard_dbs: std::sync::OnceLock<fairdb_fabric::Shard>,
    /// The clients of the other nodes of the cluster.
    pub(crate) rpcs: Mutex<HashMap<String, Arc<dyn fairdb_fabric::Rpc>>>,
    /// Shard files this node no longer holds (a copy moved away, a range split), with when
    /// they were let go: after a moment they are drained into the shards that hold their
    /// range now, then removed.
    pub(crate) retired: Mutex<HashMap<std::path::PathBuf, (String, std::time::Instant)>>,
    /// Shard splits (`/_reshard`).
    pub(crate) reshard: crate::reshard::Reshard,
    /// Automatic compaction, and the compactions under way.
    pub(crate) smoosh: crate::smoosh::Smoosh,
    /// Change hooks (`hooks` of design documents).
    pub(crate) hooks: crate::hooks::Hooks,
    /// Backups and restores (`/_backup`, `/_restore`).
    pub(crate) backups: crate::backup::Backups,
    started: std::time::Instant,
}

/// `couch_db:validate_dbname/1`: a letter first, then a-z 0-9 _ $ ( ) + - /; or one of the
/// system databases.
/// A system database, which cannot be partitioned (`couch_partition:validate_dbname/2`): one
/// whose name starts with `_`, or a `_users` or `_replicator` database of a prefix.
pub fn is_system_db(name: &str) -> bool {
    name.starts_with('_') || name.ends_with("/_users") || name.ends_with("/_replicator")
}

pub fn validate_db_name(name: &str) -> Result<(), ApiError> {
    const SYSTEM: [&str; 3] = ["_users", "_replicator", "_global_changes"];
    let ok = SYSTEM.contains(&name)
        || (name.as_bytes().first().is_some_and(|c| c.is_ascii_lowercase())
            && name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_$()+-/".contains(&c)));
    if ok && name.len() <= 238 {
        Ok(())
    } else {
        Err(ApiError::new(
            400,
            "illegal_database_name",
            format!(
                "Name: '{name}'. Only lowercase characters (a-z), digits (0-9), and any of the characters _, $, (, ), +, -, and / are allowed. Must begin with a letter."
            ),
        ))
    }
}

/// A database name as a file name: characters other than a-z 0-9 _ - as %XX.
pub(crate) fn file_name(db: &str) -> String {
    let mut out = String::with_capacity(db.len() + 5);
    for c in db.bytes() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-' {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out.push_str(".redb");
    out
}

fn db_name_of(file: &str) -> Option<String> {
    let stem = file.strip_suffix(".redb")?;
    let bytes = percent_encoding::percent_decode_str(stem).collect::<Vec<u8>>();
    String::from_utf8(bytes).ok()
}

/// The open databases of a server. Dropped with the server, they release their index files
/// and search engines, kept in process-wide registries (a server started again in the same
/// process opens them anew).
#[derive(Default)]
struct OpenDbs(Mutex<HashMap<String, Arc<DbHandle>>>);

impl Drop for OpenDbs {
    fn drop(&mut self) {
        let dbs = std::mem::take(self.0.get_mut().unwrap_or_else(|e| e.into_inner()));
        for h in dbs.values() {
            h.notifier.close();
            for d in h.db.local_shards() {
                fairdb_views::files::forget(d.instance(), None, false);
                fairdb_search::engine::forget(d.instance());
            }
        }
    }
}

/// The file in the data directory naming the layout of the directory (how databases, shards
/// and index files are named and placed).
pub const DIR_FORMAT_FILE: &str = "FAIRDB_FORMAT";
/// The newest directory layout this build uses.
pub const DIR_FORMAT_VERSION: u32 = 1;

/// The data directory's layout: a newer one than [`DIR_FORMAT_VERSION`] is refused; none (a
/// new directory, or one used before the file was kept, which has layout 1) is written.
fn check_dir_format(dir: &std::path::Path) -> std::io::Result<()> {
    if dir.join(crate::backup::RESTORING).exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "a backup was being restored into {} and was not finished: remove the directory, and restore again",
                dir.display()
            ),
        ));
    }
    let path = dir.join(DIR_FORMAT_FILE);
    let found = match std::fs::read_to_string(&path) {
        Ok(t) => t.trim().parse::<u32>().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} does not hold a format number", path.display()),
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    if found > DIR_FORMAT_VERSION {
        let e = fairdb_db::newer_format("the data directory's", found, DIR_FORMAT_VERSION);
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()));
    }
    if found < DIR_FORMAT_VERSION {
        std::fs::write(&path, format!("{DIR_FORMAT_VERSION}\n"))?;
    }
    Ok(())
}

impl Couch {
    pub fn new(config: Config) -> std::io::Result<Arc<Couch>> {
        if let Some(dir) = &config.data_dir {
            std::fs::create_dir_all(dir)?;
            check_dir_format(dir)?;
        }
        // before any file is opened
        crate::node::configure_cache(|k| {
            let set = config.ini.iter().rev().find(|(s, key, _)| s == "fairdb" && key == k);
            set.map(|(_, _, v)| v.clone())
        });
        let usage = crate::usage::Usage::new(config.data_dir.as_deref());
        // `[fairdb] usage_stats = false`: no usage counts
        let off = config
            .ini
            .iter()
            .rev()
            .find(|(s, k, _)| s == "fairdb" && k == "usage_stats")
            .is_some_and(|(_, _, v)| v.trim() == "false");
        usage.enabled.store(!off, std::sync::atomic::Ordering::Relaxed);
        // `[fairdb] usage_days`: days of daily counts kept
        if let Some(n) = config
            .ini
            .iter()
            .rev()
            .find(|(s, k, _)| s == "fairdb" && k == "usage_days")
            .and_then(|(_, _, v)| v.trim().parse::<u32>().ok())
        {
            usage.keep_days.store(n, std::sync::atomic::Ordering::Relaxed);
        }
        let couch = Couch {
            config,
            usage,
            uuid: String::new(),
            secret: String::new(),
            dbs: OpenDbs::default(),
            counter: AtomicU64::new(0),
            pw_cache: Mutex::new(HashMap::new()),
            uuid_state: Default::default(),
            lockouts: Mutex::new(Default::default()),
            bodies: Default::default(),
            vdus: Mutex::new(HashMap::new()),
            replicator: fairdb_replicator::Scheduler::new(),
            me: std::sync::Weak::new(),
            node_config: crate::node::NodeConfig::new(),
            db_events: Default::default(),
            stats: Default::default(),
            shard_dbs: Default::default(),
            rpcs: Default::default(),
            retired: Default::default(),
            reshard: Default::default(),
            smoosh: Default::default(),
            hooks: Default::default(),
            backups: Default::default(),
            started: std::time::Instant::now(),
        };
        // kept in the data directory, so they survive restarts
        let persistent = |file: &str| -> std::io::Result<String> {
            match &couch.config.data_dir {
                Some(dir) => {
                    let p = dir.join(file);
                    match std::fs::read_to_string(&p) {
                        Ok(u) if u.trim().len() == 32 => Ok(u.trim().to_string()),
                        _ => {
                            let u = couch.new_uuid();
                            std::fs::write(&p, &u)?;
                            // the secret signs session cookies: its owner's only
                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
                            }
                            Ok(u)
                        }
                    }
                }
                None => Ok(couch.new_uuid()),
            }
        };
        let uuid = persistent(".server_uuid")?;
        let secret = persistent(".secret")?;
        Ok(Arc::new_cyclic(|me| Couch {
            uuid,
            secret,
            me: me.clone(),
            ..couch
        }))
    }

    /// A server with everything in memory, for tests.
    pub fn in_memory() -> Arc<Couch> {
        Couch::new(Config::default()).expect("no files involved")
    }

    /// 32 random hex digits (`[uuids] algorithm = random`).
    /// `[chttpd_auth] iterations` now: the pbkdf2 rounds for new password hashes.
    pub fn iterations(&self) -> u64 {
        crate::node::setting(self, "chttpd_auth", "iterations")
            .and_then(|v| v.parse().ok())
            .filter(|n| *n >= 1)
            .unwrap_or(self.config.iterations)
    }

    /// `[chttpd_auth] pbkdf2_prf` now: the PRF of new password hashes (sha256 by default).
    pub fn pbkdf2_prf(&self) -> fairdb_auth::password::Prf {
        crate::node::setting(self, "chttpd_auth", "pbkdf2_prf")
            .and_then(|v| fairdb_auth::password::Prf::parse(v.trim()))
            .unwrap_or(fairdb_auth::password::Prf::Sha256)
    }

    /// The database of users (`[chttpd_auth] authentication_db`, or the older
    /// `[couch_httpd_auth]` one; `_users` by default).
    pub fn users_db(&self) -> String {
        crate::node::hot(self).users_db.clone()
    }

    /// Whether a database gets the users rules (`fabric_util:is_users_db/1`): the
    /// authentication database, or one whose last path segment is `_users`.
    pub fn is_users_db(&self, name: &str) -> bool {
        name.rsplit('/').next() == Some(fairdb_auth::users::DB) || name == crate::node::hot(self).users_db
    }

    /// Makes sure an authentication database has `_design/_auth` with the users validation
    /// function (`chttpd_auth_cache:ensure_auth_ddoc_exists/2`).
    pub fn ensure_auth_ddoc(&self, h: &DbHandle) {
        const ID: &str = "_design/_auth";
        let vdu = fairdb_auth::users::VALIDATE;
        let current = h.db.get_doc(ID, None).ok().filter(|d| !d.deleted);
        if current
            .as_ref()
            .is_some_and(|d| d.body.get("validate_doc_update").and_then(JValue::as_str) == Some(vdu))
        {
            return;
        }
        let mut doc = current.unwrap_or_else(|| Doc {
            id: ID.into(),
            ..Default::default()
        });
        if let Some(r) = doc.rev() {
            doc.revs = fairdb_db::Revs {
                start: r.pos,
                ids: vec![r.id],
            };
        }
        doc.body.insert("language".into(), JValue::Str("javascript".into()));
        doc.body.insert("validate_doc_update".into(), JValue::Str(vdu.into()));
        // a conflict means another request made it first
        if h.db.update_docs(vec![doc], Default::default()).is_ok() {
            if let Ok(i) = h.db.info() {
                h.notify(i.update_seq);
            }
        }
    }

    pub fn new_uuid(&self) -> String {
        self.counter.fetch_add(1, Ordering::Relaxed);
        fairdb_auth::password::random_salt()
    }

    /// Where a database of one file keeps it.
    pub(crate) fn path_of_db(&self, name: &str) -> Option<PathBuf> {
        self.path_of(name)
    }

    fn path_of(&self, name: &str) -> Option<PathBuf> {
        self.config.data_dir.as_ref().map(|d| d.join(file_name(name)))
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<DbHandle>>> {
        self.dbs.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A handle of a database opened with these shards (the shard map's).
    pub(crate) fn handle_for(
        &self,
        name: &str,
        db: fairdb_fabric::Db,
        map: Option<crate::shardmap::ShardMap>,
    ) -> Result<Arc<DbHandle>, ApiError> {
        self.handle(name, db, map)
    }

    fn handle(
        &self,
        name: &str,
        db: fairdb_fabric::Db,
        map: Option<crate::shardmap::ShardMap>,
    ) -> Result<Arc<DbHandle>, ApiError> {
        // the feeds' starting point, from this node's shards: opening a database asks no other
        // node (one might be waiting on this node: it is announcing the database)
        let mut seq = 0;
        for d in db.local_shards() {
            seq += d.info()?.update_seq;
        }
        Ok(Arc::new(DbHandle {
            db,
            notifier: Notifier::new(seq),
            compacting: Default::default(),
            design_cache: Default::default(),
            name: name.into(),
            couch: self.me.clone(),
            map,
            used: AtomicU64::new(self.now()),
        }))
    }

    /// Milliseconds since the server started.
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Whether an open database can be closed, to be opened again when next asked for. Asked
    /// with the open databases locked, so that no one new gets it meanwhile: nothing has its
    /// handle (a request, a feed), a shard file, an index or a transaction of theirs, and no
    /// compaction is going on or waiting. One in memory would be lost, and one with copies on
    /// other nodes is looked at by every round of internal replication: they stay open.
    fn closable(&self, name: &str, h: &Arc<DbHandle>) -> bool {
        Arc::strong_count(h) == 1
            && !h.compacting.load(std::sync::atomic::Ordering::Acquire)
            && !h.db.has_remote()
            && h.db.shards().iter().flat_map(|r| r.copies()).all(|s| {
                s.local_arc().is_some_and(|d| {
                    d.path().is_some()
                        && Arc::strong_count(d) == 1
                        && !d.in_use()
                        && !fairdb_views::files::in_use(d.instance())
                        && !fairdb_search::engine::in_use(d.instance())
                })
            })
            && !self.smoosh.wants(name)
    }

    /// Closes a database [`Couch::closable`] allowed to.
    fn close(&self, dbs: &mut HashMap<String, Arc<DbHandle>>, name: &str) {
        let Some(h) = dbs.remove(name) else { return };
        h.notifier.close();
        for d in h.db.local_shards() {
            fairdb_views::files::forget(d.instance(), None, false);
            fairdb_search::engine::forget(d.instance());
            self.smoosh.forget(d.instance());
        }
    }

    /// Before a database of `adding` shard files is opened: closes those not used for longest
    /// until it fits in `[couchdb] max_dbs_open` (500) open files. Those in use stay, even past the limit
    /// (CouchDB refuses the request then).
    fn make_room(&self, dbs: &mut HashMap<String, Arc<DbHandle>>, adding: usize) {
        let max = crate::node::setting(self, "couchdb", "max_dbs_open")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(500);
        let files = |h: &Arc<DbHandle>| h.db.local_shards().count();
        let mut open: usize = dbs.values().map(files).sum();
        if open + adding <= max {
            return;
        }
        let mut oldest: Vec<(u64, String)> = dbs
            .iter()
            .map(|(n, h)| (h.used.load(std::sync::atomic::Ordering::Relaxed), n.clone()))
            .collect();
        oldest.sort_unstable();
        for (_, n) in oldest {
            if open + adding <= max {
                return;
            }
            let Some(h) = dbs.get(&n) else { continue };
            if self.closable(&n, h) {
                open -= files(h);
                self.close(dbs, &n);
            }
        }
    }

    /// Closes the databases not used for `[fairdb] close_idle_after` seconds (300; 0: never).
    pub(crate) fn close_idle(&self) {
        let after = crate::node::setting(self, "fairdb", "close_idle_after")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(300);
        if after > 0 {
            self.close_unused_for(std::time::Duration::from_secs(after));
        }
    }

    /// Closes the databases last asked for `idle` ago or longer that nothing uses; how many
    /// were closed.
    pub fn close_unused_for(&self, idle: std::time::Duration) -> usize {
        let Some(before) = self.now().checked_sub(idle.as_millis() as u64) else {
            return 0;
        };
        let due = |h: &DbHandle| h.used.load(std::sync::atomic::Ordering::Relaxed) <= before;
        let names: Vec<String> = self
            .lock()
            .iter()
            .filter(|(_, h)| due(h))
            .map(|(n, _)| n.clone())
            .collect();
        let mut closed = 0;
        for n in names {
            // one at a time: requests get the lock in between
            let mut dbs = self.lock();
            if dbs.get(&n).is_some_and(|h| due(h) && self.closable(&n, h)) {
                self.close(&mut dbs, &n);
                closed += 1;
                drop(dbs);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        closed
    }

    /// Records a database event (`created`, `updated`, `deleted`) for `/_db_updates`.
    pub(crate) fn db_event(&self, kind: &str, name: &str) {
        self.db_events.record(&self.me, kind, name);
    }

    /// An existing database (opened on first use), or `not_found`.
    pub fn get_db(&self, name: &str) -> Result<Arc<DbHandle>, ApiError> {
        let mut dbs = self.lock();
        if let Some(h) = dbs.get(name) {
            h.used.store(self.now(), std::sync::atomic::Ordering::Relaxed);
            return Ok(h.clone());
        }
        // (a name that is no database's closes none)
        if let Some(map) = self.shard_map(name)? {
            self.make_room(&mut dbs, map.q());
        } else if self.path_of(name).is_some_and(|p| p.is_file()) {
            self.make_room(&mut dbs, 1);
        }
        // a shard map first: a database of one file that was split keeps that file until it
        // has been drained into its shards
        if let Some(map) = self.shard_map(name)? {
            let db = self.open_shards(name, &map)?;
            let h = self.handle(name, db, Some(map))?;
            dbs.insert(name.into(), h.clone());
            return Ok(h);
        }
        match self.path_of(name) {
            Some(p) if p.is_file() => {
                let h = self.handle(name, fairdb_fabric::Db::single(Database::open(name, &p)?), None)?;
                dbs.insert(name.into(), h.clone());
                Ok(h)
            }
            _ => Err(ApiError::new(404, "not_found", "Database does not exist.")),
        }
    }

    /// Creates a database (of `[cluster] q` shards, else `FAIRDB_Q`, else 1);
    /// `file_exists` when it already does.
    pub fn create_db(&self, name: &str) -> Result<Arc<DbHandle>, ApiError> {
        self.create_db_q(name, None)
    }

    /// Creates a database of `q` shards (`PUT /db?q=..`), or the default.
    pub fn create_db_q(&self, name: &str, q: Option<usize>) -> Result<Arc<DbHandle>, ApiError> {
        self.create_db_qn(name, q, None)
    }

    /// Creates a database of `q` shards with `n` copies of each (`PUT /db?q=..&n=..`;
    /// `[cluster] n`, else 3, at most the cluster's nodes).
    pub fn create_db_qn(&self, name: &str, q: Option<usize>, n: Option<usize>) -> Result<Arc<DbHandle>, ApiError> {
        self.create_db_with(name, q, n, false)
    }

    /// Creates a database of `q` shards with `n` copies, partitioned or not
    /// (`PUT /db?partitioned=true`).
    pub fn create_db_with(
        &self,
        name: &str,
        q: Option<usize>,
        n: Option<usize>,
        partitioned: bool,
    ) -> Result<Arc<DbHandle>, ApiError> {
        if partitioned && is_system_db(name) {
            return Err(ApiError::bad_request("Cannot partition a system database"));
        }
        let nodes = self.cluster_nodes().len().max(1);
        let n = n
            .or_else(|| crate::node::setting(self, "cluster", "n").and_then(|v| v.trim().parse().ok()))
            .unwrap_or(3)
            .clamp(1, nodes);
        validate_db_name(name)?;
        let q = q
            .or_else(|| crate::node::setting(self, "cluster", "q").and_then(|v| v.trim().parse().ok()))
            // the default for a whole server (and for running the tests on sharded databases)
            .or_else(|| std::env::var("FAIRDB_Q").ok().and_then(|v| v.trim().parse().ok()))
            .unwrap_or(1)
            .max(1);
        // system databases keep one shard (they are small, and their names are no document
        // ids for the shard map)
        let q = if name.starts_with('_') { 1 } else { q };
        let n = if name.starts_with('_') { 1 } else { n };
        let mut dbs = self.lock();
        let exists =
            dbs.contains_key(name) || self.path_of(name).is_some_and(|p| p.exists()) || self.shard_map(name)?.is_some();
        if exists {
            return Err(ApiError::new(
                412,
                "file_exists",
                "The database could not be created, the file already exists.",
            ));
        }
        self.make_room(&mut dbs, q);
        // several shards, or copies of one on several nodes
        let mut opened_map = None;
        let db = if q > 1 || n > 1 {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let map = crate::shardmap::ShardMap {
                ranges: fairdb_fabric::ranges(q),
                suffix: format!(".{secs}"),
                // over the cluster's nodes, in turn (all here on a node of its own)
                placement: self.placement(q, n),
                partitioned,
            };
            let db = self.open_shards(name, &map)?;
            self.put_shard_map(name, &map)?;
            // the other nodes make their shards before anything is written to them
            if let Err(e) = self.announce_db(name, &map) {
                let _ = self.announce_delete(name);
                drop(db);
                let _ = self.remove_shards(name, &map);
                let _ = self.remove_shard_map(name);
                return Err(e);
            }
            opened_map = Some(map);
            db
        } else {
            fairdb_fabric::Db::single(match self.path_of(name) {
                Some(p) => {
                    // indexes left by a database of this name that is gone
                    fairdb_views::files::forget(0, Some(&p), true);
                    Database::open(name, &p)?
                }
                None => Database::in_memory(name)?,
            })
        };
        let mut db = db;
        if partitioned {
            db.set_partitioned()?;
        }
        let h = self.handle(name, db, opened_map)?;
        dbs.insert(name.into(), h.clone());
        drop(dbs);
        self.db_event("created", name);
        // the default security object is the new database's own (couch_db_updater:
        // default_security_object/1): admin_only, or open with everyone/admin_local
        let open = matches!(
            crate::node::setting(self, "couchdb", "default_security").as_deref(),
            Some("everyone" | "admin_local")
        );
        let sec = if open {
            JValue::Object(Default::default())
        } else {
            crate::access::default_security()
        };
        h.db.set_security(&sec)?;
        if self.is_users_db(name) {
            self.ensure_auth_ddoc(&h);
        }
        Ok(h)
    }

    pub fn delete_db(&self, name: &str) -> Result<(), ApiError> {
        // a database over several nodes goes on every node
        let spread = self
            .shard_map(name)?
            .is_some_and(|m| m.placement.iter().flatten().any(|n| n != &self.config.node_name));
        let r = self.delete_db_inner(name);
        if r.is_ok() && spread {
            self.announce_delete(name)?;
        }
        // the authentication database's watcher starts over when the db it watched goes
        // (chttpd_auth_cache), making sure the current one has _design/_auth
        if r.is_ok() && self.is_users_db(name) && name != self.users_db() {
            if let Ok(h) = self.get_db(&self.users_db()) {
                self.ensure_auth_ddoc(&h);
            }
        }
        r
    }

    /// A database made on another node of the cluster: its map recorded, this node's shards
    /// made and opened.
    pub(crate) fn adopt_db(&self, name: &str, map: &crate::shardmap::ShardMap) -> Result<(), ApiError> {
        let mut dbs = self.lock();
        if dbs.contains_key(name) {
            return Ok(());
        }
        let mut db = self.open_shards(name, map)?;
        self.put_shard_map(name, map)?;
        // this node's shards of a partitioned database are partitioned from the start
        if map.partitioned {
            for d in db.local_shards() {
                if !d.is_partitioned()? {
                    d.set_partitioned()?;
                }
            }
            db.refresh_partitioned();
        }
        let h = self.handle(name, db, Some(map.clone()))?;
        dbs.insert(name.into(), h);
        drop(dbs);
        self.db_event("created", name);
        Ok(())
    }

    /// Deletes a database on this node only (another node of the cluster asks).
    pub(crate) fn delete_db_here(&self, name: &str) -> Result<(), ApiError> {
        self.delete_db_inner(name)
    }

    fn delete_db_inner(&self, name: &str) -> Result<(), ApiError> {
        let r = self.delete_db_files(name);
        if r.is_ok() {
            self.usage.forget(name);
        }
        r
    }

    fn delete_db_files(&self, name: &str) -> Result<(), ApiError> {
        let mut dbs = self.lock();
        let open = dbs.remove(name);
        let was_open = open.is_some();
        // its feeds end with it, and its indexes
        if let Some(h) = &open {
            h.notifier.close();
            for d in h.db.local_shards() {
                fairdb_views::files::forget(d.instance(), None, false);
                fairdb_search::engine::forget(d.instance());
            }
        }
        if let Some(p) = self.path_of(name) {
            fairdb_views::files::forget(0, Some(&p), true);
        }
        if let Some(map) = self.shard_map(name)? {
            drop(open);
            self.remove_shards(name, &map)?;
            self.remove_shard_map(name)?;
            // the file of one it was split from, not drained yet
            if let Some(p) = self.path_of(name).filter(|p| p.exists()) {
                self.retired.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
                let _ = fairdb_storage::remove_files(&p);
            }
            drop(dbs);
            self.db_event("deleted", name);
            return Ok(());
        }
        match self.path_of(name) {
            Some(p) if p.exists() => {
                fairdb_storage::remove_files(&p)
                    .map_err(|e| ApiError::new(500, "internal_server_error", e.to_string()))?;
                drop(dbs);
                self.db_event("deleted", name);
                Ok(())
            }
            _ if was_open && self.config.data_dir.is_none() => {
                drop(dbs);
                self.db_event("deleted", name);
                Ok(())
            }
            _ => Err(ApiError::new(404, "not_found", "Database does not exist.")),
        }
    }

    /// Every database name, sorted.
    pub fn all_dbs(&self) -> Vec<String> {
        let mut names: Vec<String> = self.lock().keys().cloned().collect();
        if let Some(dir) = &self.config.data_dir {
            if let Ok(rd) = std::fs::read_dir(dir) {
                names.extend(
                    rd.flatten()
                        .filter_map(|e| db_name_of(&e.file_name().to_string_lossy()))
                        .filter(|n| n != crate::shardmap::DBS),
                );
            }
        }
        names.extend(self.sharded_names().unwrap_or_default());
        names.sort();
        names.dedup();
        names
    }

    /// How many databases are open.
    pub fn open_count(&self) -> usize {
        self.lock().len()
    }

    /// Seconds since the server started.
    pub fn uptime(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// The size of a database's files: the database file and its value log (0 in memory).
    pub fn file_size(&self, name: &str) -> u64 {
        let size = |p: &std::path::Path| fairdb_storage::disk_size(p);
        if let Some(p) = self.path_of(name).filter(|p| p.is_file()) {
            return size(&p);
        }
        match self.shard_map(name) {
            Ok(Some(map)) => self
                .shard_paths(name, &map)
                .unwrap_or_default()
                .iter()
                .map(|(_, p)| size(p))
                .sum(),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_files() {
        for ok in ["a", "abc", "a1_$()+-/x", "_users", "_replicator"] {
            assert!(validate_db_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "A", "1a", "_foo", "a b", "a.b", "aé"] {
            assert!(validate_db_name(bad).is_err(), "{bad}");
        }
        for n in ["a", "a/b", "x$(y)+z-_", "_users"] {
            assert_eq!(db_name_of(&file_name(n)).as_deref(), Some(n));
        }
        assert_eq!(file_name("a/b"), "a%2Fb.redb");
    }
}
