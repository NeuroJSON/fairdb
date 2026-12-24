//! Backups of a running server (FairDB), and restoring them.
//!
//! `POST /_backup` (server admins) copies databases into a new directory of `[backup] dir`
//! while they are read and written; `POST /_restore` makes a database of one in a backup;
//! `fairdb restore` makes a data directory of a whole one ([`restore_dir`]).
//!
//! - **Consistent**: each shard file is copied from one snapshot
//!   ([`fairdb_db::Snapshot`]); the snapshots of a database's shards are taken together,
//!   before any is copied. Databases are copied one after another.
//! - **Whole or not there**: a backup is made in `<name>.<server>.partial`, and gets its name
//!   once every file is on the disk and `BACKUP.json` lists them (size, SHA-256). What a
//!   failed backup leaves is removed; what a killed server leaves, by its next backup.
//! - **A data directory**: laid out as the server's own, without the indexes, which are
//!   built again when asked for. Shard maps name no node, so that any node name will do.
//! - **Private**: a full backup has `local.ini` (password hashes) and `.secret` (which signs
//!   session cookies); its files are readable by their owner only.
//!
//! `[backup] dir` cannot be set over HTTP: an admin's password does not say where on the
//! machine files are written.

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::Method;
use fairdb_db::{Database, Snapshot};
use fairdb_jvalue::{JValue, Object};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::couch::{file_name, validate_db_name, Couch, DIR_FORMAT_FILE};
use crate::shardmap::{shard_file, ShardMap, DBS};
use crate::util::{json as answer, ApiError, ApiResult, Req};

/// The list of a backup's files, written last.
pub const MANIFEST: &str = "BACKUP.json";
/// The manifest's version.
const FORMAT: u64 = 1;
/// In a data directory while `fairdb restore` fills it: the server does not start with it.
pub const RESTORING: &str = "RESTORING";
/// Jobs remembered after they ended.
const KEEP_JOBS: usize = 20;
/// Room left on the disk of a backup beyond what it is expected to take.
const SPARE: u64 = 64 << 20;

type R<T> = Result<T, ApiError>;

fn failed(what: impl std::fmt::Display) -> ApiError {
    ApiError::new(500, "backup_error", what.to_string())
}

/// An I/O error with the path it is about.
fn at<T>(path: &Path, r: std::io::Result<T>) -> R<T> {
    r.map_err(|e| failed(format!("{}: {e}", path.display())))
}

fn unix_now() -> u64 {
    fairdb_db::time::now_ms() / 1000
}

/// A backup or restore, running or ended.
pub(crate) struct Job {
    id: u64,
    kind: &'static str,
    backup: String,
    database: Option<String>,
    started: u64,
    done: AtomicU64,
    total: AtomicU64,
    state: Mutex<JobState>,
}

#[derive(Default)]
struct JobState {
    /// What it is doing.
    current: String,
    updated: u64,
    /// Ended: when, and with which error.
    ended: Option<(u64, Option<ApiError>)>,
}

impl Job {
    fn state(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn running(&self) -> bool {
        self.state().ended.is_none()
    }

    fn on(&self, what: &str) {
        let mut s = self.state();
        s.current = what.to_string();
        s.updated = unix_now();
    }

    /// Bytes done since the last call.
    fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
        self.state().updated = unix_now();
    }

    fn progress(&self) -> u64 {
        let total = self.total.load(Ordering::Relaxed);
        (self.done.load(Ordering::Relaxed).min(total) * 100)
            .checked_div(total)
            .unwrap_or(0)
    }

    fn json(&self) -> Value {
        let s = self.state();
        let mut v = json!({
            "id": self.id,
            "type": self.kind,
            "backup": self.backup,
            "started_on": self.started,
            "state": match &s.ended {
                None => "running",
                Some((_, None)) => "completed",
                Some((_, Some(_))) => "failed",
            },
        });
        if let Some(d) = &self.database {
            v["database"] = json!(d);
        }
        match &s.ended {
            None => v["progress"] = json!(self.progress()),
            Some((t, e)) => {
                v["ended_on"] = json!(t);
                if let Some(e) = e {
                    v["error"] = json!(e.error);
                    v["reason"] = json!(e.reason);
                }
            }
        }
        v
    }
}

/// The server's backup jobs: one at a time.
#[derive(Default)]
pub(crate) struct Backups {
    jobs: Mutex<Vec<Arc<Job>>>,
}

impl Backups {
    fn jobs(&self) -> std::sync::MutexGuard<'_, Vec<Arc<Job>>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers a job; refused while another runs.
    fn begin(&self, kind: &'static str, backup: impl FnOnce() -> R<String>, database: Option<String>) -> R<Arc<Job>> {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let mut jobs = self.jobs();
        if let Some(j) = jobs.iter().find(|j| j.running()) {
            return Err(ApiError::new(
                409,
                "conflict",
                format!("A {} is running ({}).", j.kind, j.backup),
            ));
        }
        let job = Arc::new(Job {
            id: IDS.fetch_add(1, Ordering::Relaxed),
            kind,
            backup: backup()?,
            database,
            started: unix_now(),
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            state: Default::default(),
        });
        job.on("starting");
        jobs.push(job.clone());
        while jobs.len() > KEEP_JOBS {
            jobs.remove(0);
        }
        Ok(job)
    }

    /// The running one, for `/_active_tasks`.
    pub fn tasks_json(&self, node: &str) -> Vec<Value> {
        let jobs = self.jobs();
        let running = jobs.iter().filter(|j| j.running());
        running
            .map(|j| {
                let s = j.state();
                json!({
                    "type": j.kind,
                    "node": node,
                    "pid": format!("<0.{}.1>", j.id),
                    "backup": j.backup,
                    "database": j.database,
                    "phase": s.current,
                    "progress": j.progress(),
                    "started_on": j.started,
                    "updated_on": s.updated,
                })
            })
            .collect()
    }
}

/// Runs a job in a thread of its own; with `wait`, until its end.
fn run(
    couch: &Couch,
    job: Arc<Job>,
    wait: bool,
    work: impl FnOnce(&Couch, &Job) -> R<()> + Send + 'static,
) -> ApiResult {
    let end = |job: &Job, r: Result<(), ApiError>| {
        match &r {
            Ok(()) => fairdb_log::notice!("{} {}: done", job.kind, job.backup),
            Err(e) => fairdb_log::error!("{} {}: {}", job.kind, job.backup, e.reason),
        }
        job.state().ended = Some((unix_now(), r.err()));
    };
    let Some(c) = couch.me.upgrade() else {
        let e = failed("the server is stopping");
        end(&job, Err(e.clone()));
        return Err(e);
    };
    let j = job.clone();
    let thread = std::thread::Builder::new().name(job.kind.into()).spawn(move || {
        // (a panic is an end too: the next job would be refused for ever)
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&c, &j)));
        end(&j, r.unwrap_or_else(|_| Err(failed("it stopped on an internal error"))));
    });
    let thread = match thread {
        Ok(t) => t,
        Err(e) => {
            let e = failed(e);
            end(&job, Err(e.clone()));
            return Err(e);
        }
    };
    if wait {
        let _ = thread.join();
        if let Some((_, Some(e))) = &job.state().ended {
            return Err(e.clone());
        }
    }
    let mut v = job.json();
    v["ok"] = json!(true);
    Ok(answer(if wait { 201 } else { 202 }, &v.into()))
}

/// `[backup] dir`, for a server that can make backups.
fn root(couch: &Couch) -> R<PathBuf> {
    let refuse = |m: &str| ApiError::new(400, "backup_unavailable", m);
    let data = couch
        .config
        .data_dir
        .as_ref()
        .ok_or_else(|| refuse("The databases are in memory."))?;
    if couch.cluster_nodes().len() > 1 {
        return Err(refuse(
            "Backups are of a server of its own, not of a cluster's node: replicate the databases instead.",
        ));
    }
    let dir = crate::node::setting(couch, "backup", "dir")
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .ok_or_else(|| refuse("No directory for backups: set [backup] dir in the server's ini file."))?;
    let dir = PathBuf::from(dir);
    if std::path::absolute(&dir).ok() == std::path::absolute(data).ok() {
        return Err(refuse("[backup] dir is the data directory."));
    }
    Ok(dir)
}

/// A shard split leaves writes in files that are about to go: no backup meanwhile.
fn no_split(couch: &Couch) -> R<()> {
    if couch.reshard.busy() || couch.has_retired() {
        return Err(ApiError::new(
            409,
            "conflict",
            "A shard split is running: back up when it has ended.",
        ));
    }
    Ok(())
}

/// `GET /_backup`, `POST /_backup {"databases": [...], "wait": true}`.
pub fn backup_req(couch: &Couch, rest: &[&str], req: &Req) -> ApiResult {
    crate::access::check_server_admin(req)?;
    match (&req.method, rest) {
        (&Method::GET | &Method::HEAD, []) => {
            let dir = root(couch)?;
            let list: Vec<Value> = backups(&dir)?.iter().map(|(n, m)| summary(n, m)).collect();
            let jobs: Vec<Value> = couch.backups.jobs().iter().map(|j| j.json()).collect();
            Ok(answer(200, &json!({"backups": list, "jobs": jobs}).into()))
        }
        (&Method::GET | &Method::HEAD, [name]) => {
            let m = manifest(&root(couch)?.join(plain(name)?))?;
            Ok(answer(200, &m.into()))
        }
        (&Method::POST, []) => {
            let dir = root(couch)?;
            let body = options(req, &["databases", "wait"])?;
            let only = match body.get("databases") {
                None | Some(JValue::Null) => None,
                Some(v) => Some(names(v)?),
            };
            for db in only.iter().flatten() {
                couch.get_db(db)?;
            }
            no_split(couch)?;
            // (before the job begins: one that begins has to end)
            let wait = flag(&body, "wait")?;
            let job = couch.backups.begin("backup", || new_name(&dir), None)?;
            run(couch, job, wait, move |c, job| make(c, job, &dir, only))
        }
        (_, []) => Err(ApiError::method_not_allowed("GET,POST")),
        _ => Err(ApiError::method_not_allowed("GET")),
    }
}

/// `POST /_restore {"backup": "...", "database": "...", "as": "...", "wait": true}`.
pub fn restore_req(couch: &Couch, req: &Req) -> ApiResult {
    crate::access::check_server_admin(req)?;
    if req.method != Method::POST {
        return Err(ApiError::method_not_allowed("POST"));
    }
    let dir = root(couch)?;
    let body = options(req, &["backup", "database", "as", "wait"])?;
    let text = |k: &str| match body.get(k) {
        None | Some(JValue::Null) => Ok(None),
        Some(JValue::Str(v)) => Ok(Some(v.to_string())),
        Some(_) => Err(ApiError::bad_request(format!("`{k}` must be a string"))),
    };
    let need = |k: &str| text(k)?.ok_or_else(|| ApiError::bad_request(format!("`{k}` is required")));
    let (backup, database) = (need("backup")?, need("database")?);
    let name = text("as")?.unwrap_or_else(|| database.clone());
    validate_db_name(&name)?;
    let from = dir.join(plain(&backup)?);
    let m = manifest(&from)?;
    let entry = m["databases"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["name"] == json!(database))
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("The backup has no database {database}.")))?;
    if exists(couch, &name)? {
        return Err(taken());
    }
    let wait = flag(&body, "wait")?;
    let job = couch.backups.begin("restore", || Ok(backup), Some(name.clone()))?;
    run(couch, job, wait, move |c, job| {
        restore_db(c, job, &from, &m, &entry, &name)
    })
}

fn taken() -> ApiError {
    ApiError::new(
        412,
        "file_exists",
        "The database could not be created, the file already exists.",
    )
}

fn exists(couch: &Couch, name: &str) -> R<bool> {
    Ok(couch.path_of_db(name).is_some_and(|p| p.exists()) || couch.shard_map(name)?.is_some())
}

fn options(req: &Req, known: &[&str]) -> R<Object> {
    let body = req.json_object()?;
    match body.keys().find(|k| !known.contains(&&***k)) {
        Some(k) => Err(ApiError::bad_request(format!("unknown field `{k}`"))),
        None => Ok(body),
    }
}

fn flag(body: &Object, key: &str) -> R<bool> {
    match body.get(key) {
        None | Some(JValue::Null) => Ok(false),
        Some(JValue::Bool(b)) => Ok(*b),
        Some(_) => Err(ApiError::bad_request(format!("`{key}` must be true or false"))),
    }
}

fn names(v: &JValue) -> R<Vec<String>> {
    let bad = || ApiError::bad_request("`databases` must be a list of names");
    let list = v.as_array().filter(|a| !a.is_empty()).ok_or_else(bad)?;
    let mut out: Vec<String> = list
        .iter()
        .map(|x| x.as_str().map(String::from).ok_or_else(bad))
        .collect::<R<_>>()?;
    out.sort();
    out.dedup();
    Ok(out)
}

/// A backup's name as given by a client: one directory of `[backup] dir`.
fn plain(name: &str) -> R<&str> {
    let ok = !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0']);
    ok.then_some(name).ok_or_else(|| ApiError::not_found("no such backup"))
}

/// A backup's name: when it began.
fn new_name(dir: &Path) -> R<String> {
    at(dir, private_dir(dir))?;
    let base = fairdb_replicator::iso8601(unix_now()).replace(':', "-");
    let mut name = base.clone();
    let mut n = 1;
    while dir.join(&name).exists() {
        n += 1;
        name = format!("{base}-{n}");
    }
    Ok(name)
}

/// The complete backups of a directory, by name.
fn backups(dir: &Path) -> R<Vec<(String, Value)>> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(format!("{}: {e}", dir.display()))),
    };
    let mut out: Vec<(String, Value)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if name.ends_with(".partial") {
                return None;
            }
            Some((name, manifest(&e.path()).ok()?))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn summary(name: &str, m: &Value) -> Value {
    let dbs: Vec<Value> = m["databases"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| d["name"].clone())
        .collect();
    let bytes: u64 = files_in(m).map(|(_, size, _)| size).sum();
    json!({
        "name": name,
        "started_on": m["started_on"],
        "ended_on": m["ended_on"],
        "full": m["full"],
        "bytes": bytes,
        "databases": dbs,
    })
}

/// A backup's manifest; refused when it is of a newer layout.
fn manifest(dir: &Path) -> R<Value> {
    let path = dir.join(MANIFEST);
    let text = match std::fs::read(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ApiError::not_found("no such backup")),
        Err(e) => return Err(failed(format!("{}: {e}", path.display()))),
    };
    let m: Value = serde_json::from_slice(&text).map_err(|e| failed(format!("{}: {e}", path.display())))?;
    match m["fairdb_backup"].as_u64() {
        Some(v) if v <= FORMAT => Ok(m),
        Some(v) => Err(failed(format!(
            "The backup has format {v}, newer than this release reads ({FORMAT})."
        ))),
        None => Err(failed(format!("{} is not a backup's list of files", path.display()))),
    }
}

/// The files a manifest lists: path, size, SHA-256.
fn files_in(m: &Value) -> impl Iterator<Item = (&str, u64, &str)> {
    let files = m["files"].as_array().into_iter().flatten();
    files.filter_map(|f| Some((f["path"].as_str()?, f["size"].as_u64()?, f["sha256"].as_str()?)))
}

/// A path of a manifest under `dir`: never outside of it.
fn under(dir: &Path, path: &str) -> R<PathBuf> {
    let p = Path::new(path);
    let plain = !path.is_empty() && p.components().all(|c| matches!(c, std::path::Component::Normal(_)));
    plain
        .then(|| dir.join(p))
        .ok_or_else(|| failed(format!("a bad path in the backup's list of files: {path:?}")))
}

// ---------------------------------------------------------------------------------------
// files

/// Makes a directory (and those above it), readable by its owner only.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// A new file, readable by its owner only.
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// Makes the names in a directory durable.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Bytes free for this process on the disk of `dir` (`None` when that is not known).
fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let s = rustix::fs::statvfs(dir).ok()?;
        s.f_bavail.checked_mul(s.f_frsize)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

fn room_for(dir: &Path, bytes: u64) -> R<()> {
    match free_space(dir) {
        Some(free) if free < bytes.saturating_add(SPARE) => Err(ApiError::new(
            507,
            "insufficient_storage",
            format!(
                "{} has {} MB free, and about {} MB are needed.",
                dir.display(),
                free >> 20,
                bytes.saturating_add(SPARE) >> 20
            ),
        )),
        _ => Ok(()),
    }
}

/// Reads a file through, `each` given its bytes; its size and SHA-256.
fn digest(path: &Path, mut each: impl FnMut(&[u8]) -> std::io::Result<()>) -> R<(u64, String)> {
    let mut f = at(path, std::fs::File::open(path))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0;
    loop {
        let n = at(path, f.read(&mut buf))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
        each(&buf[..n]).map_err(failed)?;
    }
    Ok((size, h.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}

/// Checks a backup's file against its list, and with `to` copies it there.
fn check_file(from: &Path, (path, size, sha): (&str, u64, &str), to: Option<&Path>, job: &mut dyn FnMut(u64)) -> R<()> {
    let src = under(from, path)?;
    let mut out = match to {
        Some(p) => {
            if let Some(d) = p.parent() {
                at(d, private_dir(d))?;
            }
            Some(at(p, private_file(p))?)
        }
        None => None,
    };
    let got = digest(&src, |b| {
        job(b.len() as u64);
        out.as_mut().map_or(Ok(()), |f| f.write_all(b))
    })?;
    if got != (size, sha.to_string()) {
        return Err(failed(format!(
            "{} is damaged: it is not as the backup's list of files has it.",
            src.display()
        )));
    }
    if let (Some(f), Some(p)) = (out, to) {
        at(p, f.sync_all())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// backing up

/// A database about to be copied: its snapshots, with where they go.
struct Taken {
    name: String,
    map: Option<ShardMap>,
    shards: Vec<(String, Snapshot)>,
}

fn make(couch: &Couch, job: &Job, dir: &Path, only: Option<Vec<String>>) -> R<()> {
    // what a backup of this server left when the server was killed
    let mine = format!(".{}.partial", &couch.uuid[..12.min(couch.uuid.len())]);
    for e in at(dir, std::fs::read_dir(dir))?.flatten() {
        if e.file_name().to_string_lossy().ends_with(&mine) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let part = dir.join(format!("{}{mine}", job.backup));
    let r = fill(couch, job, &part, only).and_then(|()| {
        let to = dir.join(&job.backup);
        at(&to, std::fs::rename(&part, &to))?;
        at(dir, sync_dir(dir))
    });
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&part);
    }
    r
}

fn fill(couch: &Couch, job: &Job, to: &Path, only: Option<Vec<String>>) -> R<()> {
    at(to, private_dir(to))?;
    let full = only.is_none();
    let names = only.unwrap_or_else(|| couch.all_dbs());
    // what it should take: the bytes in use, copied, then read again for their checksums
    let mut expected = 0;
    for n in &names {
        if let Ok(h) = couch.get_db(n) {
            for d in h.db.local_shards() {
                expected += d.sizes()?.1;
            }
        }
    }
    room_for(to, expected)?;
    job.total.store(expected.max(1) * 2, Ordering::Relaxed);
    let mut databases = Vec::new();
    let mut maps: Vec<(String, ShardMap)> = Vec::new();
    for n in &names {
        let t = match take(couch, n) {
            Ok(t) => t,
            // deleted since the list was made
            Err(e) if e.status == 404 && full => continue,
            Err(e) => return Err(e),
        };
        job.on(n);
        let mut shards = Vec::new();
        for (path, snap) in t.shards {
            let file = under(to, &path)?;
            if let Some(d) = file.parent() {
                at(d, private_dir(d))?;
            }
            let info = snap.info()?;
            let mut told = 0;
            snap.copy_to(&file, &mut |bytes| {
                job.add(bytes - told);
                told = bytes;
                true
            })?;
            shards.push(json!({
                "path": path,
                "update_seq": info.update_seq,
                "doc_count": info.doc_count,
                "doc_del_count": info.doc_del_count,
            }));
        }
        let mut entry = json!({"name": t.name, "shards": shards});
        if let Some(m) = t.map {
            entry["shard_map"] = Value::from(&JValue::Object(m.body(None)));
            maps.push((t.name, m));
        }
        databases.push(entry);
    }
    job.on("server files");
    if !maps.is_empty() {
        let path = to.join(format!("{DBS}.redb"));
        let d = Database::open(DBS, &path)?;
        for (n, m) in &maps {
            crate::shardmap::put_map_doc(&d, n, m.body(None))?;
        }
    }
    if full {
        server_files(couch, to)?;
    }
    at(
        to,
        std::fs::write(
            to.join(DIR_FORMAT_FILE),
            format!("{}\n", crate::couch::DIR_FORMAT_VERSION),
        ),
    )?;
    job.on("checksums");
    let mut files = Vec::new();
    list(to, "", &mut files, &mut |n| job.add(n))?;
    let m = json!({
        "fairdb_backup": FORMAT,
        "fairdb": env!("CARGO_PKG_VERSION"),
        "server": couch.uuid,
        "started_on": job.started,
        "ended_on": unix_now(),
        "full": full,
        "databases": databases,
        "files": files,
    });
    let path = to.join(MANIFEST);
    let mut f = at(&path, private_file(&path))?;
    let text = serde_json::to_vec_pretty(&m).map_err(failed)?;
    at(&path, f.write_all(&text).and_then(|()| f.sync_all()))?;
    at(to, sync_dir(to))
}

/// The snapshots of a database's shards, taken together, and its shard map as of then.
fn take(couch: &Couch, name: &str) -> R<Taken> {
    let h = couch.get_db(name)?;
    let mut shards = Vec::new();
    let file = file_name(name);
    let stem = file.strip_suffix(".redb").unwrap_or(&file);
    let ranges = h.db.shard_ranges();
    for (i, d) in h.db.local_shards().enumerate() {
        let path = match &h.map {
            None => file.clone(),
            Some(m) => shard_file(Path::new(""), stem, ranges[i], &m.suffix)
                .to_string_lossy()
                .replace('\\', "/"),
        };
        shards.push((path, d.snapshot()?));
    }
    // (a split that began since may have moved writes to files not among these)
    no_split(couch)?;
    if shards.len() != ranges.len() {
        return Err(failed(format!("{name}: some of its shards are not on this server")));
    }
    Ok(Taken {
        name: name.to_string(),
        map: h.map.clone(),
        shards,
    })
}

/// What a server has besides its databases: saved settings, its identity, usage counts.
fn server_files(couch: &Couch, to: &Path) -> R<()> {
    let Some(data) = &couch.config.data_dir else {
        return Ok(());
    };
    let settings = couch.config.config_file.clone();
    let local = settings.unwrap_or_else(|| data.join("local.ini"));
    for (from, name) in [
        (local, "local.ini"),
        (data.join(".server_uuid"), ".server_uuid"),
        (data.join(".secret"), ".secret"),
    ] {
        match std::fs::read(&from) {
            Ok(b) => {
                let p = to.join(name);
                at(&p, private_file(&p).and_then(|mut f| f.write_all(&b)))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(format!("{}: {e}", from.display()))),
        }
    }
    if let Some(snap) = couch.usage.snapshot() {
        let d = to.join(".fairdb");
        at(&d, private_dir(&d))?;
        snap.copy_to(&d.join("usage.redb"), &[], &mut |_| true)
            .map_err(failed)?;
    }
    Ok(())
}

/// Lists the files under `dir` with their sizes and checksums, each made durable and private.
fn list(dir: &Path, prefix: &str, out: &mut Vec<Value>, read: &mut dyn FnMut(u64)) -> R<()> {
    let mut entries: Vec<_> = at(dir, std::fs::read_dir(dir).and_then(Iterator::collect::<Result<_, _>>))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for e in entries {
        let path = e.path();
        let name = format!("{prefix}{}", e.file_name().to_string_lossy());
        if path.is_dir() {
            list(&path, &format!("{name}/"), out, read)?;
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            at(
                &path,
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)),
            )?;
        }
        let f = at(&path, std::fs::OpenOptions::new().write(true).open(&path))?;
        at(&path, f.sync_all())?;
        let (size, sha) = digest(&path, |b| {
            read(b.len() as u64);
            Ok(())
        })?;
        out.push(json!({"path": name, "size": size, "sha256": sha}));
    }
    at(dir, sync_dir(dir))
}

// ---------------------------------------------------------------------------------------
// restoring

/// Makes a database `name` of one in a backup: its files copied and checked aside, then
/// moved into place, all at once for everyone who asks for the database.
fn restore_db(couch: &Couch, job: &Job, from: &Path, m: &Value, entry: &Value, name: &str) -> R<()> {
    let data = couch
        .config
        .data_dir
        .as_ref()
        .ok_or_else(|| failed("no data directory"))?;
    let map = match entry.get("shard_map") {
        Some(b) => match JValue::from(b.clone()) {
            JValue::Object(o) => {
                Some(crate::shardmap::map_of(&o).ok_or_else(|| failed("a bad shard map in the backup"))?)
            }
            _ => return Err(failed("a bad shard map in the backup")),
        },
        None => None,
    }
    .map(|m| ShardMap {
        // names of its own: another database (or a deleted one) may have had the backup's
        suffix: format!(".{}", unix_now()),
        ..m
    });
    let shards: Vec<&str> = entry["shards"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["path"].as_str())
        .collect();
    let file = file_name(name);
    let stem = file.strip_suffix(".redb").unwrap_or(&file);
    let targets: Vec<PathBuf> = match &map {
        Some(m) => m.ranges.iter().map(|r| shard_file(data, stem, *r, &m.suffix)).collect(),
        None => vec![data.join(&file)],
    };
    if shards.is_empty() || shards.len() != targets.len() {
        return Err(failed("the backup's list of the database's shards is not whole"));
    }
    // each shard's files: itself, and its value log's
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut copies = Vec::new();
    let aside = data.join(".restore");
    let _ = std::fs::remove_dir_all(&aside);
    let mut bytes = 0;
    for (i, (shard, target)) in shards.iter().zip(&targets).enumerate() {
        let log = format!("{shard}.log.");
        let mut whole = false;
        for f in files_in(m) {
            let rest = if f.0 == *shard {
                whole = true;
                ""
            } else if f.0.starts_with(&log) {
                &f.0[shard.len()..]
            } else {
                continue;
            };
            let tmp = aside.join(format!("{i}{rest}"));
            let mut t = target.clone().into_os_string();
            t.push(rest);
            bytes += f.1;
            copies.push((f, tmp.clone()));
            // the value logs first: a database file is there only with all it needs
            let at = if rest.is_empty() { moves.len() } else { 0 };
            moves.insert(at, (tmp, PathBuf::from(t)));
        }
        if !whole {
            return Err(failed(format!("{shard} is not in the backup's list of files")));
        }
    }
    room_for(data, bytes)?;
    job.total.store(bytes.max(1), Ordering::Relaxed);
    job.on("copying");
    let r = (|| {
        at(&aside, private_dir(&aside))?;
        for (f, tmp) in copies {
            check_file(from, f, Some(&tmp), &mut |n| job.add(n))?;
        }
        job.on("opening");
        // no one makes or asks for a database of this name meanwhile
        let mut dbs = couch.lock();
        if dbs.contains_key(name) || exists(couch, name)? {
            return Err(taken());
        }
        for t in &targets {
            // what a deleted database of this name left
            fairdb_views::files::forget(0, Some(t), true);
            fairdb_storage::remove_files(t).map_err(failed)?;
            if let Some(d) = t.parent() {
                at(d, std::fs::create_dir_all(d))?;
            }
        }
        let placed = (|| {
            for (tmp, to) in &moves {
                at(to, std::fs::rename(tmp, to))?;
            }
            for t in &targets {
                if let Some(d) = t.parent() {
                    at(d, sync_dir(d))?;
                }
            }
            let db = match &map {
                Some(m) => couch.open_shards(name, m)?,
                None => fairdb_fabric::Db::single(Database::open(name, &targets[0])?),
            };
            let h = couch.handle_for(name, db, map.clone())?;
            if let Some(m) = &map {
                couch.put_shard_map(name, m)?;
            }
            Ok(h)
        })();
        match placed {
            Ok(h) => {
                dbs.insert(name.into(), h);
                Ok(())
            }
            Err(e) => {
                for t in &targets {
                    let _ = fairdb_storage::remove_files(t);
                }
                Err(e)
            }
        }
    })();
    let _ = std::fs::remove_dir_all(&aside);
    r?;
    couch.db_event("created", name);
    Ok(())
}

/// Makes a data directory of a backup (`fairdb restore BACKUP --data DIR`): every file
/// checked and copied into `to`, which must be empty or not there. Without `to`, only
/// checks the backup. Answers what was done.
pub fn restore_dir(from: &Path, to: Option<&Path>) -> Result<String, String> {
    let m = manifest(from).map_err(|e| {
        if e.status == 404 {
            format!("{} is not a complete backup: it has no {MANIFEST}", from.display())
        } else {
            e.reason
        }
    })?;
    let files: Vec<_> = files_in(&m).collect();
    let bytes: u64 = files.iter().map(|f| f.1).sum();
    let n = m["databases"].as_array().map_or(0, Vec::len);
    let what = format!("{n} databases, {} files, {} MB", files.len(), bytes >> 20);
    let go = || -> R<()> {
        let Some(to) = to else {
            for f in &files {
                check_file(from, *f, None, &mut |_| {})?;
            }
            return Ok(());
        };
        let empty = match std::fs::read_dir(to) {
            // (a file system of its own has this one from the start)
            Ok(rd) => rd.flatten().all(|e| e.file_name() == "lost+found"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => return Err(failed(format!("{}: {e}", to.display()))),
        };
        if !empty {
            return Err(failed(format!(
                "{} is not empty: a backup is restored into a new directory",
                to.display()
            )));
        }
        at(to, private_dir(to))?;
        room_for(to, bytes)?;
        let mark = to.join(RESTORING);
        at(&mark, private_file(&mark))?;
        for f in &files {
            check_file(from, *f, Some(&under(to, f.0)?), &mut |_| {})?;
            if let Some(d) = under(to, f.0)?.parent() {
                at(d, sync_dir(d))?;
            }
        }
        at(&mark, std::fs::remove_file(&mark))?;
        at(to, sync_dir(to))
    };
    go().map_err(|e| e.reason)?;
    Ok(match to {
        Some(to) => format!("restored {what} into {}", to.display()),
        None => format!("the backup is whole: {what}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_disk_has_no_room_for_is_refused() {
        let dir = std::env::temp_dir();
        assert!(room_for(&dir, 0).is_ok());
        if free_space(&dir).is_some() {
            assert_eq!(room_for(&dir, u64::MAX).unwrap_err().status, 507);
        }
    }

    #[test]
    fn paths_stay_inside() {
        let d = Path::new("/d");
        assert_eq!(under(d, "shards/a/b.redb").unwrap(), d.join("shards/a/b.redb"));
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "./x"] {
            assert!(under(d, bad).is_err(), "{bad}");
        }
        for bad in ["", ".", "..", "a/b", "a\\b", "C:x", ".x"] {
            assert!(plain(bad).is_err(), "{bad}");
        }
    }
}
