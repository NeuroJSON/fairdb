//! Shard splits of a server that is killed on the way: they go on when it starts again.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct Server {
    child: Child,
    url: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        // not asked to stop: killed
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start(dir: &Path) -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fairdb"))
        .arg("--data")
        .arg(dir)
        .args(["--bind", "127.0.0.1:0"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("http://") {
        line.clear();
        assert!(err.read_line(&mut line).unwrap() > 0, "no address");
    }
    let at = line.find("http://").unwrap();
    let url = line[at..].split_whitespace().next().unwrap().to_string();
    std::thread::spawn(move || err.lines().map_while(Result::ok).for_each(drop));
    Server { child, url }
}

fn call(s: &Server, method: &str, path: &str, body: Option<Value>) -> Value {
    let mut r = reqwest::blocking::Client::new().request(method.parse().unwrap(), format!("{}{path}", s.url));
    if let Some(b) = body {
        r = r.json(&b);
    }
    let r = r.send().unwrap();
    let status = r.status();
    let v: Value = r.json().unwrap();
    assert!(status.is_success(), "{method} {path}: {status} {v}");
    v
}

fn until(s: &Server, id: &str, what: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let j = call(s, "GET", &format!("/_reshard/jobs/{id}"), None);
        if what(&j) {
            return j;
        }
        assert!(Instant::now() < end, "{j}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn split(s: &Server) -> String {
    let made = call(s, "POST", "/_reshard/jobs", Some(json!({"type": "split", "db": "s"})));
    made[0]["id"].as_str().unwrap().to_string()
}

#[test]
fn a_split_goes_on_after_the_server_was_killed() {
    let dir = Dir(std::env::temp_dir().join(format!("fairdb-split-killed-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let mut s = start(&dir.0);
    call(&s, "PUT", "/s", None);
    for k in 0..4 {
        let docs: Vec<Value> = (0..1000)
            .map(|i| json!({"_id": format!("d{k}{i:03}"), "n": i}))
            .collect();
        call(&s, "POST", "/s/_bulk_docs", Some(json!({"docs": docs})));
    }
    call(&s, "PUT", "/s/_local/ck", Some(json!({"at": 1})));

    // stopped, with a reason: so it stays
    let stop = json!({"state": "stopped", "reason": "tonight"});
    call(&s, "PUT", "/_reshard/state", Some(stop.clone()));
    let id = split(&s);
    until(&s, &id, |j| j["job_state"] == "stopped");
    drop(s);
    s = start(&dir.0);
    assert_eq!(call(&s, "GET", "/_reshard/state", None), stop);
    let j = until(&s, &id, |j| j["job_state"] == "stopped");
    assert_eq!(j["split_state"], "new");

    // killed at each step it is seen in
    call(&s, "PUT", "/_reshard/state", Some(json!({"state": "running"})));
    for step in [
        "initial_copy",
        "topoff1",
        "copy_local_docs",
        "update_shardmap",
        "source_delete",
    ] {
        let j = until(&s, &id, |j| {
            j["job_state"] == "completed" || j["split_state"] == step || j["split_state"] == "source_delete"
        });
        assert_ne!(j["job_state"], "failed", "{j}");
        call(&s, "PUT", &format!("/s/at-{step}"), Some(json!({"step": step})));
        drop(s);
        s = start(&dir.0);
        assert_eq!(call(&s, "GET", "/s", None)["doc_count"].as_u64().unwrap() / 1000, 4);
    }
    let j = until(&s, &id, |j| j["job_state"] == "completed" || j["job_state"] == "failed");
    assert_eq!(j["job_state"], "completed", "{j}");
    let info = call(&s, "GET", "/s", None);
    assert_eq!((&info["cluster"]["q"], &info["doc_count"]), (&json!(2), &json!(4005)));
    assert_eq!(call(&s, "GET", "/s/_local/ck", None)["at"], 1);
    assert!(!dir.0.join("s.redb").exists());
    // and the two halves at once
    let made = call(&s, "POST", "/_reshard/jobs", Some(json!({"type": "split", "db": "s"})));
    drop(s);
    s = start(&dir.0);
    for m in made.as_array().unwrap() {
        let id = m["id"].as_str().unwrap();
        let j = until(&s, id, |j| j["job_state"] == "completed" || j["job_state"] == "failed");
        assert_eq!(j["job_state"], "completed", "{j}");
    }
    let info = call(&s, "GET", "/s", None);
    assert_eq!((&info["cluster"]["q"], &info["doc_count"]), (&json!(4), &json!(4005)));
    assert_eq!(call(&s, "GET", "/_reshard", None)["completed"], 3);
}
