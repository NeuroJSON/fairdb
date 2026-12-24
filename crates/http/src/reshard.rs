//! `/_reshard`: splitting shards (docs/clustering.md, step 4), with CouchDB's API
//! (`mem3_reshard_httpd`) and the steps of its split jobs (`mem3_reshard_job`).
//!
//! A job splits one range of a database into two halves, on every node that holds a copy
//! of it, while the database stays open for reads and writes:
//!
//! 1. `initial_copy`: each node copies its copy of the range into two new shard files, the
//!    documents whose id hashes into each half (`fairdb_fabric::sync::sync_range`);
//! 2. `topoff1`: the same again from where it got to, until a pass finds nothing new;
//! 3. `copy_local_docs`: `_local` documents (replication checkpoints...) go to their half;
//! 4. `update_shardmap`: a last pass, then the shard map has the two halves (on the same
//!    nodes) where the range was; each node opens the database again with them;
//! 5. `source_delete`: the range's old file, let go by the map, is drained into the halves
//!    (writes that reached it before a node saw the new map) and removed
//!    ([`crate::couch::Couch::reconcile_shards`]); then the job is `completed`.
//!
//! A database of one file (not sharded) is split the same way: its file is the range
//! `00000000-ffffffff` on this node.
//!
//! Jobs are kept in the data directory ([`JOBS_FILE`]), written at each step: one cut short
//! by a restart goes on when the server starts again. It copies from the start of the range,
//! into the half files it has (what they hold already is not sent again), or, once the map
//! has the halves, only waits for the old file to be drained. A step that fails for a
//! node that does not answer is tried again (`[reshard] max_retries`, `retry_interval_sec`).

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fairdb_fabric::wire;
use fairdb_jvalue::{JValue, Object};
use serde_json::{json, Value};

use crate::couch::Couch;
use crate::shardmap::ShardMap;
use crate::util::{obj, s, ApiError};

/// How long a half file stays kept for a split that has not finished (a node's own record).
const PROTECT_FOR: Duration = Duration::from_secs(3600);

/// The jobs, in the data directory.
pub(crate) const JOBS_FILE: &str = ".reshard.json";

/// Tries of a job after its first (`[reshard] max_retries`), and the seconds between them
/// (`[reshard] retry_interval_sec`): enough for the other nodes of a cluster to start again.
const RETRIES: u64 = 5;
const RETRY_AFTER: u64 = 10;

/// Top-off passes at most before the map is changed anyway (the last pass is under it).
const TOPOFF_PASSES: usize = 5;

#[derive(Default)]
pub struct Reshard {
    /// The data directory, where the jobs are kept.
    dir: Option<PathBuf>,
    /// Held while the jobs are written: the last write has the last state.
    saving: Mutex<()>,
    /// Held from reading a shard map to writing it back with the halves: jobs of the same
    /// database change it one after another.
    switching: Mutex<()>,
    state: Mutex<State>,
    /// Half files of splits in progress on this node, kept from the cleanup of files no
    /// map names, until the map names them (or a while has passed).
    protected: Mutex<HashMap<PathBuf, Instant>>,
}

#[derive(Default)]
struct State {
    /// Stopped, with the reason given (`PUT /_reshard/state`).
    stopped: Option<Option<String>>,
    jobs: Vec<Job>,
    next: u64,
}

#[derive(Clone, Debug)]
struct Job {
    id: String,
    db: String,
    range: (u32, u32),
    /// The end of the names of the shard files it makes (`.<time the database was made>`).
    suffix: String,
    node: String,
    source: String,
    targets: [String; 2],
    /// new, running, stopped, completed, failed
    job_state: &'static str,
    split_state: &'static str,
    /// Stopped by its own `PUT .../state` (with a reason).
    stop: Option<Option<String>>,
    start: u64,
    update: u64,
    history: Vec<(u64, String, Option<String>)>,
    error: Option<String>,
    /// `DELETE`d: its thread ends.
    removed: bool,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The two halves of a range (`mem3_util:split_range/2` with 2).
pub fn halves((lo, hi): (u32, u32)) -> [(u32, u32); 2] {
    let mid = lo + (hi - lo) / 2;
    [(lo, mid), (mid + 1, hi)]
}

/// A shard's name as CouchDB gives it: `shards/<lo>-<hi>/<db>.<suffix>`.
fn shard_name(db: &str, r: (u32, u32), suffix: &str) -> String {
    format!("shards/{}/{db}{suffix}", fairdb_fabric::range_name(r))
}

/// A state's name as the `&'static str` a [`Job`] has.
fn known(name: &str) -> Option<&'static str> {
    [
        "new",
        "running",
        "stopped",
        "completed",
        "failed",
        "initial_copy",
        "topoff1",
        "copy_local_docs",
        "update_shardmap",
        "source_delete",
    ]
    .into_iter()
    .find(|k| *k == name)
}

/// A stop and its reason: `null` when not stopped, else `[reason]`.
fn stop_json(stop: &Option<Option<String>>) -> Value {
    stop.as_ref().map_or(Value::Null, |why| json!([why]))
}

fn stop_of(v: &Value) -> Option<Option<String>> {
    v.as_array()
        .map(|a| a.first().and_then(Value::as_str).map(str::to_string))
}

impl Job {
    fn active(&self) -> bool {
        !self.removed && matches!(self.job_state, "new" | "running" | "stopped")
    }

    fn saved(&self) -> Value {
        json!({
            "id": self.id, "db": self.db, "range": fairdb_fabric::range_name(self.range),
            "suffix": self.suffix, "node": self.node, "source": self.source, "targets": self.targets,
            "job_state": self.job_state, "split_state": self.split_state, "stop": stop_json(&self.stop),
            "start": self.start, "update": self.update, "history": self.history, "error": self.error,
        })
    }

    fn from_saved(v: &Value) -> Option<Job> {
        let text = |k: &str| v.get(k)?.as_str().map(str::to_string);
        Some(Job {
            id: text("id")?,
            db: text("db")?,
            range: fairdb_fabric::parse_range(&text("range")?)?,
            suffix: text("suffix")?,
            node: text("node")?,
            source: text("source")?,
            targets: serde_json::from_value(v.get("targets")?.clone()).ok()?,
            job_state: known(&text("job_state")?)?,
            split_state: known(&text("split_state")?)?,
            stop: stop_of(v.get("stop")?),
            start: v.get("start")?.as_u64()?,
            update: v.get("update")?.as_u64()?,
            history: serde_json::from_value(v.get("history")?.clone()).ok()?,
            error: text("error"),
            removed: false,
        })
    }
}

impl State {
    fn from_saved(text: &str) -> Option<State> {
        let v: Value = serde_json::from_str(text).ok()?;
        let jobs = v.get("jobs")?.as_array()?;
        Some(State {
            stopped: stop_of(v.get("stopped")?),
            jobs: jobs.iter().map(Job::from_saved).collect::<Option<_>>()?,
            next: v.get("next")?.as_u64()?,
        })
    }
}

impl Reshard {
    /// The jobs kept in a data directory. Those under way wait for [`Couch::resume_reshard`].
    pub(crate) fn open(dir: Option<PathBuf>) -> std::io::Result<Reshard> {
        let mut state = State::default();
        if let Some(p) = dir.as_ref().map(|d| d.join(JOBS_FILE)) {
            match std::fs::read_to_string(&p) {
                Ok(t) => match State::from_saved(&t) {
                    Some(st) => state = st,
                    // not worth the server: the splits are to be asked for again
                    None => {
                        let bad = p.with_extension("json.bad");
                        fairdb_log::error!(
                            "the jobs that split shards cannot be read: {} is now {}",
                            p.display(),
                            bad.display()
                        );
                        std::fs::rename(&p, &bad)?;
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        for j in state.jobs.iter_mut().filter(|j| j.active()) {
            j.job_state = "new";
            j.history
                .push((now(), "new".into(), Some("the server started again".into())));
        }
        Ok(Reshard {
            dir,
            state: Mutex::new(state),
            ..Default::default()
        })
    }

    /// Writes the jobs down, whole or not at all.
    fn save(&self) {
        let Some(dir) = &self.dir else { return };
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let v = {
            let st = self.lock();
            let jobs: Vec<Value> = st.jobs.iter().filter(|j| !j.removed).map(Job::saved).collect();
            json!({"stopped": stop_json(&st.stopped), "next": st.next, "jobs": jobs})
        };
        let write = || -> std::io::Result<()> {
            let tmp = dir.join(format!("{JOBS_FILE}.tmp"));
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(v.to_string().as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, dir.join(JOBS_FILE))
        };
        if let Err(e) = write() {
            fairdb_log::error!("the jobs that split shards could not be written down: {e}");
        }
    }

    /// The half files of a job on this node.
    fn half_files(&self, j: &Job) -> Vec<PathBuf> {
        let Some(dir) = &self.dir else { return Vec::new() };
        let file = crate::couch::file_name(&j.db);
        let stem = file.strip_suffix(".redb").unwrap_or(&file);
        halves(j.range)
            .into_iter()
            .map(|r| crate::shardmap::shard_file(dir, stem, r, &j.suffix))
            .collect()
    }

    /// Whether a job is under way (a node of its own then looks after let-go files).
    pub fn busy(&self) -> bool {
        self.lock().jobs.iter().any(Job::active)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps a half file from the cleanup while its split runs.
    pub(crate) fn protect(&self, p: PathBuf) {
        self.protected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(p, Instant::now());
    }

    /// The half files kept now: those of the jobs under way here, and of other nodes' jobs.
    pub(crate) fn protected(&self) -> Vec<PathBuf> {
        let jobs: Vec<Job> = self.lock().jobs.iter().filter(|j| j.active()).cloned().collect();
        let mine = jobs.iter().flat_map(|j| self.half_files(j));
        let mut m = self.protected.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, t| t.elapsed() < PROTECT_FOR);
        m.keys().cloned().chain(mine).collect()
    }

    fn unprotect(&self, paths: &[PathBuf]) {
        let mut m = self.protected.lock().unwrap_or_else(|e| e.into_inner());
        for p in paths {
            m.remove(p);
        }
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Job)) {
        let mut st = self.lock();
        if let Some(j) = st.jobs.iter_mut().find(|j| j.id == id) {
            f(j);
            j.update = now();
        }
    }

    fn get(&self, id: &str) -> Option<Job> {
        self.lock().jobs.iter().find(|j| j.id == id).cloned()
    }

    /// Puts a job in a state (`running`, `stopped`), written down when it was not in it.
    fn enter(&self, id: &str, state: &'static str, why: Option<String>) {
        if self.get(id).is_some_and(|j| j.job_state != state) {
            self.update(id, |j| {
                j.job_state = state;
                j.history.push((now(), state.into(), why));
            });
            self.save();
        }
    }

    /// Waits before a job is tried again; false when it was removed meanwhile.
    fn wait(&self, id: &str, how_long: Duration) -> bool {
        let end = Instant::now() + how_long;
        while Instant::now() < end {
            if self.get(id).is_none_or(|j| j.removed) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    }

    /// Whether the job may go on now; waits while it (or resharding) is stopped. False when
    /// it was removed.
    fn may_go_on(&self, id: &str) -> bool {
        loop {
            let (removed, paused) = {
                let st = self.lock();
                match st.jobs.iter().find(|j| j.id == id) {
                    None => (true, false),
                    Some(j) => (j.removed, j.stop.is_some() || st.stopped.is_some()),
                }
            };
            if removed {
                return false;
            }
            if !paused {
                self.enter(id, "running", None);
                return true;
            }
            let why = self.get(id).and_then(|j| j.stop.flatten());
            self.enter(id, "stopped", why);
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn job_json(j: &Job) -> JValue {
    let mut o = Object::new();
    o.insert("id".into(), s(&j.id));
    o.insert("type".into(), s("split"));
    o.insert("job_state".into(), s(j.job_state));
    o.insert("split_state".into(), s(j.split_state));
    let mut info = Object::new();
    if let Some(e) = &j.error {
        info.insert("reason".into(), s(e));
    }
    o.insert("state_info".into(), JValue::Object(info));
    o.insert("node".into(), s(&j.node));
    o.insert("source".into(), s(&j.source));
    o.insert("target".into(), JValue::Array(j.targets.iter().map(s).collect()));
    o.insert("start_time".into(), s(fairdb_replicator::iso8601(j.start)));
    o.insert("update_time".into(), s(fairdb_replicator::iso8601(j.update)));
    o.insert(
        "history".into(),
        JValue::Array(
            j.history
                .iter()
                .map(|(t, kind, detail)| {
                    obj(vec![
                        ("timestamp", s(fairdb_replicator::iso8601(*t))),
                        ("type", s(kind)),
                        ("detail", detail.as_deref().map_or(JValue::Null, s)),
                    ])
                })
                .collect(),
        ),
    );
    JValue::Object(o)
}

fn reason_of(body: &JValue) -> Result<(String, Option<String>), ApiError> {
    let state = body
        .get("state")
        .and_then(JValue::as_str)
        .ok_or_else(|| ApiError::bad_request("`state` field missing"))?;
    if state != "running" && state != "stopped" {
        return Err(ApiError::bad_request(format!("Invalid state `{state}`")));
    }
    let reason = match body.get("reason") {
        None | Some(JValue::Null) => None,
        Some(JValue::Str(r)) => Some(r.to_string()),
        Some(_) => return Err(ApiError::bad_request("`reason` must be a string")),
    };
    Ok((state.to_string(), reason))
}

impl Couch {
    /// `GET /_reshard`: the jobs counted by state, and resharding's own state.
    pub(crate) fn reshard_summary(&self) -> JValue {
        let st = self.reshard.lock();
        let count = |k: &str| JValue::UInt(st.jobs.iter().filter(|j| j.job_state == k).count() as u64);
        obj(vec![
            ("completed", count("completed")),
            ("failed", count("failed")),
            ("running", count("running")),
            ("stopped", count("stopped")),
            ("total", JValue::UInt(st.jobs.len() as u64)),
            ("state", s(if st.stopped.is_some() { "stopped" } else { "running" })),
            (
                "state_reason",
                st.stopped.clone().flatten().as_deref().map_or(JValue::Null, s),
            ),
        ])
    }

    /// `GET /_reshard/state`.
    pub(crate) fn reshard_state(&self) -> JValue {
        let st = self.reshard.lock();
        obj(vec![
            ("state", s(if st.stopped.is_some() { "stopped" } else { "running" })),
            (
                "reason",
                st.stopped.clone().flatten().as_deref().map_or(JValue::Null, s),
            ),
        ])
    }

    /// `PUT /_reshard/state`: stops or starts every job.
    pub(crate) fn set_reshard_state(&self, body: &JValue) -> Result<(), ApiError> {
        let (state, reason) = reason_of(body)?;
        self.reshard.lock().stopped = (state == "stopped").then_some(reason);
        self.reshard.save();
        Ok(())
    }

    /// `GET /_reshard/jobs`.
    pub(crate) fn reshard_jobs(&self) -> JValue {
        let st = self.reshard.lock();
        let jobs: Vec<JValue> = st.jobs.iter().filter(|j| !j.removed).map(job_json).collect();
        obj(vec![
            ("total_rows", JValue::UInt(jobs.len() as u64)),
            ("offset", JValue::UInt(0)),
            ("jobs", JValue::Array(jobs)),
        ])
    }

    /// `GET /_reshard/jobs/{id}`.
    pub(crate) fn reshard_job(&self, id: &str) -> Result<JValue, ApiError> {
        self.reshard
            .get(id)
            .filter(|j| !j.removed)
            .map(|j| job_json(&j))
            .ok_or_else(|| ApiError::not_found(format!("Job `{id}` not found")))
    }

    /// `GET /_reshard/jobs/{id}/state`.
    pub(crate) fn reshard_job_state(&self, id: &str) -> Result<JValue, ApiError> {
        let j = self
            .reshard
            .get(id)
            .filter(|j| !j.removed)
            .ok_or_else(|| ApiError::not_found(format!("Job `{id}` not found")))?;
        Ok(obj(vec![
            ("state", s(j.job_state)),
            ("reason", j.stop.clone().flatten().as_deref().map_or(JValue::Null, s)),
        ]))
    }

    /// `PUT /_reshard/jobs/{id}/state`: stops or resumes one job.
    pub(crate) fn set_reshard_job_state(&self, id: &str, body: &JValue) -> Result<(), ApiError> {
        let (state, reason) = reason_of(body)?;
        let mut st = self.reshard.lock();
        let j = st
            .jobs
            .iter_mut()
            .find(|j| j.id == id && !j.removed)
            .ok_or_else(|| ApiError::not_found(format!("Job `{id}` not found")))?;
        j.stop = (state == "stopped").then_some(reason);
        drop(st);
        self.reshard.save();
        Ok(())
    }

    /// `DELETE /_reshard/jobs/{id}`: forgets a job (one under way stops where it is; files it
    /// made that no map names are drained back and removed).
    pub(crate) fn remove_reshard_job(&self, id: &str) -> Result<(), ApiError> {
        let mut st = self.reshard.lock();
        let i = st
            .jobs
            .iter()
            .position(|j| j.id == id && !j.removed)
            .ok_or_else(|| ApiError::not_found(format!("Job `{id}` not found")))?;
        if st.jobs[i].active() {
            // its thread sees it, and forgets it
            st.jobs[i].removed = true;
        } else {
            st.jobs.remove(i);
        }
        drop(st);
        self.reshard.save();
        Ok(())
    }

    /// `POST /_reshard/jobs`: `{"type": "split", "db": ...}`, with `range` (or `shard`) to split
    /// one range, else every range. One job per range, started at once (unless resharding is
    /// stopped); answers `[{ok, id, node, shard}]`.
    pub(crate) fn create_reshard_jobs(&self, body: &JValue) -> Result<Vec<JValue>, ApiError> {
        let get = |k: &str| body.get(k).and_then(JValue::as_str);
        match get("type") {
            Some("split") => {}
            Some(t) => return Err(ApiError::bad_request(format!("`{t}` is not a supported job type"))),
            None => return Err(ApiError::bad_request("`type` field missing")),
        }
        if let Some(n) = get("node") {
            if n != self.config.node_name && !self.cluster_nodes().iter().any(|(x, _)| x == n) {
                return Err(ApiError::bad_request(format!("Unknown node `{n}`")));
            }
        }
        let db = match (get("db"), get("shard")) {
            (Some(d), _) => d.to_string(),
            // shards/<lo>-<hi>/<db>.<suffix>
            (None, Some(sh)) => {
                let rest = sh
                    .strip_prefix("shards/")
                    .and_then(|r| r.split_once('/'))
                    .map(|(_, f)| f);
                match rest.and_then(|f| f.rsplit_once('.')) {
                    Some((d, _)) => d.to_string(),
                    None => return Err(ApiError::bad_request(format!("Invalid shard `{sh}`"))),
                }
            }
            (None, None) => return Err(ApiError::bad_request("`db` or `shard` field missing")),
        };
        if self.config.data_dir.is_none() {
            return Err(ApiError::bad_request("Splitting shards needs a data directory"));
        }
        if db.starts_with('_') {
            return Err(ApiError::bad_request("System databases are not split"));
        }
        // the database's ranges now (one file: the whole range)
        let h = self.get_db(&db)?;
        let (ranges, suffix, new_suffix) = match &h.map {
            Some(m) => (m.ranges.clone(), m.suffix.clone(), m.suffix.clone()),
            // its shards are the first it has
            None => (vec![(0, u32::MAX)], String::new(), format!(".{}", now())),
        };
        let wanted: Vec<(u32, u32)> = match (get("range"), get("shard")) {
            (Some(r), _) => {
                let r = fairdb_fabric::parse_range(r)
                    .ok_or_else(|| ApiError::bad_request(format!("Invalid range `{r}`")))?;
                if !ranges.contains(&r) {
                    return Err(ApiError::bad_request(format!(
                        "Range `{}` is not a shard of `{db}`",
                        fairdb_fabric::range_name(r)
                    )));
                }
                vec![r]
            }
            (None, Some(sh)) => {
                let r = sh
                    .strip_prefix("shards/")
                    .and_then(|x| x.split_once('/'))
                    .and_then(|(r, _)| fairdb_fabric::parse_range(r))
                    .filter(|r| ranges.contains(r))
                    .ok_or_else(|| ApiError::bad_request(format!("Shard `{sh}` not found")))?;
                vec![r]
            }
            (None, None) => ranges,
        };
        let mut out = Vec::new();
        let mut started = Vec::new();
        for r in wanted {
            if r.1 - r.0 < 1 {
                return Err(ApiError::bad_request("A range of one hash cannot be split"));
            }
            let id = {
                let mut st = self.reshard.lock();
                if st.jobs.iter().any(|j| j.db == db && j.range == r && j.active()) {
                    return Err(ApiError::new(409, "conflict", "A job already splits that range"));
                }
                st.next += 1;
                let id = format!("{:03}-{}", st.next, &self.new_uuid()[..16]);
                let [a, b] = halves(r);
                let t = now();
                st.jobs.push(Job {
                    id: id.clone(),
                    db: db.clone(),
                    range: r,
                    suffix: new_suffix.clone(),
                    node: self.config.node_name.clone(),
                    source: shard_name(&db, r, &suffix),
                    targets: [shard_name(&db, a, &suffix), shard_name(&db, b, &suffix)],
                    job_state: "new",
                    split_state: "new",
                    stop: None,
                    start: t,
                    update: t,
                    history: vec![(t, "new".into(), None)],
                    error: None,
                    removed: false,
                });
                id
            };
            out.push(obj(vec![
                ("ok", JValue::Bool(true)),
                ("id", s(&id)),
                ("node", s(&self.config.node_name)),
                ("shard", s(shard_name(&db, r, &suffix))),
            ]));
            started.push(id);
        }
        self.reshard.save();
        for id in started {
            self.start_split(id);
        }
        Ok(out)
    }

    /// Goes on with the jobs that a stop of the server cut short, as the server starts.
    pub(crate) fn resume_reshard(&self) {
        // a database's one file, left where its shards are in the map already: writes that
        // reached it last are to be drained into them
        for n in self.sharded_names().unwrap_or_default() {
            if let Some(p) = self.path_of_db(&n).filter(|p| p.exists()) {
                let mut retired = self.retired.lock().unwrap_or_else(|e| e.into_inner());
                retired.insert(p, (n, Instant::now()));
            }
        }
        let ids: Vec<String> = {
            let st = self.reshard.lock();
            st.jobs.iter().filter(|j| j.active()).map(|j| j.id.clone()).collect()
        };
        for id in ids {
            fairdb_log::notice!("the shard split {id} goes on");
            self.start_split(id);
        }
    }

    fn start_split(&self, id: String) {
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("reshard".into()).spawn(move || {
            if let Some(c) = me.upgrade() {
                c.run_split(&id);
            }
        });
    }

    /// Runs a split job to its end (see the module's notes).
    fn run_split(self: Arc<Self>, id: &str) {
        let Some(job) = self.reshard.get(id) else { return };
        let set = |k: &str, or: u64| {
            crate::node::setting(&self, "reshard", k)
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(or)
        };
        let mut made: Vec<PathBuf> = Vec::new();
        let mut tries = 0;
        let r = loop {
            match self.split_steps(&job, &mut made) {
                // a node that does not answer, a disk that is full: later, from the start
                Err(e) if e.status >= 500 && tries < set("max_retries", RETRIES) => {
                    tries += 1;
                    fairdb_log::warning!("the shard split {id} is tried again: {}", e.reason);
                    self.reshard.update(id, |j| {
                        j.split_state = "new";
                        j.history.push((now(), "new".into(), Some(e.reason)));
                    });
                    self.reshard.save();
                    if !self
                        .reshard
                        .wait(id, Duration::from_secs(set("retry_interval_sec", RETRY_AFTER)))
                    {
                        break Ok(false);
                    }
                }
                r => break r,
            }
        };
        self.reshard.unprotect(&made);
        match r {
            Ok(true) => self.reshard.update(id, |j| {
                j.job_state = "completed";
                j.split_state = "completed";
                j.history.push((now(), "completed".into(), None));
            }),
            Ok(false) => {}
            Err(e) => {
                fairdb_log::error!("the shard split {id} failed: {}", e.reason);
                self.reshard.update(id, |j| {
                    j.job_state = "failed";
                    j.error = Some(e.reason.clone());
                    j.history.push((now(), "failed".into(), Some(e.reason)));
                });
            }
        }
        // one removed on its way is forgotten
        self.reshard.lock().jobs.retain(|j| !(j.id == id && j.removed));
        self.reshard.save();
    }

    fn step(&self, job: &Job, name: &'static str) -> bool {
        if !self.reshard.may_go_on(&job.id) {
            return false;
        }
        self.reshard.update(&job.id, |j| {
            j.split_state = name;
            j.history.push((now(), name.into(), None));
        });
        self.reshard.save();
        true
    }

    /// The steps; false when the job was removed on the way.
    fn split_steps(&self, job: &Job, made: &mut Vec<PathBuf>) -> Result<bool, ApiError> {
        let db = &job.db;
        let suffix = job.suffix.clone();
        // the range's nodes; none when the map has its halves already (the server stopped
        // after that step)
        let (nodes, single) = {
            let h = self.get_db(db)?;
            match &h.map {
                Some(m) => match m.ranges.iter().position(|r| *r == job.range) {
                    Some(i) => (Some(m.nodes_of(i, &self.config.node_name)), false),
                    None if m.suffix == suffix
                        && (job.split_state == "source_delete"
                            || halves(job.range).iter().all(|r| m.ranges.contains(r))) =>
                    {
                        (None, self.path_of_db(db).is_some_and(|p| p.exists()))
                    }
                    None => return Err(ApiError::new(409, "conflict", "The range is no longer a shard")),
                },
                None => (Some(vec![self.config.node_name.clone()]), true),
            }
        };
        if let Some(nodes) = nodes {
            if !self.split_and_switch(job, &nodes, single, made)? {
                return Ok(false);
            }
        }
        if !self.step(job, "source_delete") {
            return Ok(false);
        }
        // the old file here drained and gone (other nodes drain theirs when they see the map)
        let source_here = if single {
            self.path_of_db(db)
        } else {
            self.config.data_dir.as_ref().map(|d| {
                let file = crate::couch::file_name(db);
                let stem = file.strip_suffix(".redb").unwrap_or(&file).to_string();
                crate::shardmap::shard_file(d, &stem, job.range, &suffix)
            })
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        while let Some(p) = &source_here {
            if !p.exists() || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
            self.reconcile_shards();
        }
        Ok(true)
    }

    /// The steps up to the shard map having the halves; false when the job was removed.
    fn split_and_switch(
        &self,
        job: &Job,
        nodes: &[String],
        single: bool,
        made: &mut Vec<PathBuf>,
    ) -> Result<bool, ApiError> {
        let (db, suffix) = (&job.db, &job.suffix);
        let halves = halves(job.range);
        let mut since: HashMap<String, [u64; 2]> = nodes.iter().map(|n| (n.clone(), [0, 0])).collect();
        let pass =
            |locals: bool, since: &mut HashMap<String, [u64; 2]>, made: &mut Vec<PathBuf>| -> Result<u64, ApiError> {
                let mut sent = 0;
                for n in nodes {
                    let from = since[n];
                    let (to, k, paths) = self.split_copy_on(n, db, job.range, suffix, from, locals)?;
                    made.extend(paths);
                    since.insert(n.clone(), to);
                    sent += k;
                }
                Ok(sent)
            };
        if !self.step(job, "initial_copy") {
            return Ok(false);
        }
        pass(false, &mut since, made)?;
        if !self.step(job, "topoff1") {
            return Ok(false);
        }
        for _ in 0..TOPOFF_PASSES {
            if pass(false, &mut since, made)? == 0 {
                break;
            }
        }
        if !self.step(job, "copy_local_docs") {
            return Ok(false);
        }
        pass(true, &mut since, made)?;
        if !self.step(job, "update_shardmap") {
            return Ok(false);
        }
        {
            let _one = self.reshard.switching.lock().unwrap_or_else(|e| e.into_inner());
            // the map as it is now must still have the range, on the same nodes
            let mut map = match self.shard_map(db)? {
                Some(m) => m,
                None if single => ShardMap {
                    ranges: vec![(0, u32::MAX)],
                    suffix: suffix.clone(),
                    placement: vec![vec![self.config.node_name.clone()]],
                    partitioned: self.get_db(db).is_ok_and(|h| h.db.is_partitioned()),
                },
                None => return Err(ApiError::new(409, "conflict", "The database is gone")),
            };
            let i = map
                .ranges
                .iter()
                .position(|r| *r == job.range)
                .ok_or_else(|| ApiError::new(409, "conflict", "The range is no longer a shard"))?;
            if map.nodes_of(i, &self.config.node_name) != nodes {
                return Err(ApiError::new(409, "conflict", "The range's copies moved"));
            }
            pass(false, &mut since, made)?;
            map.ranges.splice(i..=i, halves);
            let copies = map.nodes_of(i, &self.config.node_name);
            map.placement.splice(i..=i, [copies.clone(), copies]);
            self.put_shard_map(db, &map)?;
            if single {
                // the database's one file is let go, to be drained into its shards
                if let Some(p) = self.path_of_db(db) {
                    self.retired
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(p, (db.clone(), Instant::now()));
                }
            }
            // the database opens again with its new map
            self.reconcile_shards();
        }
        Ok(true)
    }

    /// One copying pass of a split on a node (here, or through its RPC): the range's copy
    /// there into the two half files from `since`; answers where it got to, the revisions
    /// sent, and (here) the half files.
    fn split_copy_on(
        &self,
        node: &str,
        db: &str,
        range: (u32, u32),
        suffix: &str,
        since: [u64; 2],
        locals: bool,
    ) -> Result<([u64; 2], u64, Vec<PathBuf>), ApiError> {
        if node == self.config.node_name {
            return self.split_copy_here(db, range, suffix, since, locals);
        }
        let a = wire::obj(vec![
            ("db", wire::s(db)),
            ("range", wire::s(&fairdb_fabric::range_name(range))),
            ("suffix", wire::s(suffix)),
            ("since", JValue::Array(since.iter().map(|n| wire::u(*n)).collect())),
            ("locals", JValue::Bool(locals)),
        ]);
        let v = self.rpc_for(node)?.call("reshard_copy", a)?;
        let to = wire::get_list(&v, "since")?;
        let to = [
            to.first().and_then(fairdb_fabric::wire::as_u64).unwrap_or(0),
            to.get(1).and_then(fairdb_fabric::wire::as_u64).unwrap_or(0),
        ];
        Ok((to, wire::get_u64(&v, "sent")?, Vec::new()))
    }

    /// [`Couch::split_copy_on`] here (also what another node's `reshard_copy` call runs).
    pub(crate) fn split_copy_here(
        &self,
        db: &str,
        range: (u32, u32),
        suffix: &str,
        since: [u64; 2],
        locals: bool,
    ) -> Result<([u64; 2], u64, Vec<PathBuf>), ApiError> {
        let dir = self
            .config
            .data_dir
            .clone()
            .ok_or_else(|| ApiError::bad_request("Splitting shards needs a data directory"))?;
        let h = self.get_db(db)?;
        let i =
            h.db.shard_ranges()
                .iter()
                .position(|r| *r == range)
                .ok_or_else(|| ApiError::new(409, "conflict", "The range is not a shard here"))?;
        let source = h.db.shards()[i]
            .copies()
            .iter()
            .find(|c| c.local().is_some())
            .ok_or_else(|| ApiError::new(409, "conflict", "No copy of the range here"))?;
        let file = crate::couch::file_name(db);
        let stem = file.strip_suffix(".redb").unwrap_or(&file).to_string();
        let mut to = since;
        let mut sent = 0;
        let mut paths = Vec::new();
        for (k, half) in halves(range).into_iter().enumerate() {
            let p = crate::shardmap::shard_file(&dir, &stem, half, suffix);
            self.reshard.protect(p.clone());
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| ApiError::new(500, "internal_server_error", e.to_string()))?;
            }
            // one gone since the last pass (this node started again meanwhile) starts over
            let from = if p.exists() { since[k] } else { 0 };
            let target = fairdb_fabric::Shard::from(fairdb_db::Database::open(db, &p)?);
            let done = fairdb_fabric::sync::sync_range(source, &target, from, Some(half))?;
            if locals {
                fairdb_fabric::sync::copy_locals(source, &target, Some(half))?;
            }
            // the settings, as the range's
            if target.revs_limit()? != source.revs_limit()? {
                target.set_revs_limit(source.revs_limit()?)?;
            }
            if target.purged_infos_limit()? != source.purged_infos_limit()? {
                target.set_purged_infos_limit(source.purged_infos_limit()?)?;
            }
            if let Some(p) = source.auto_purge()? {
                if target.auto_purge()?.as_ref() != Some(&p) {
                    target.set_auto_purge(&p)?;
                }
            }
            if let (Ok(Some(sec)), Ok(None)) = (source.security(), target.security()) {
                target.set_security(&sec)?;
            }
            to[k] = done.seq;
            sent += done.sent;
            paths.push(p);
        }
        Ok((to, sent, paths))
    }
}
