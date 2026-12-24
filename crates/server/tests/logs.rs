//! The log and the audit trail of the server as a process: what is written where, and that
//! no password or setting's value is in either.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

struct Server {
    child: Child,
    url: String,
    dir: PathBuf,
    stderr: Arc<Mutex<String>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(tag: &str, ini: &str) -> Server {
    let dir = std::env::temp_dir().join(format!("fairdb-logs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("local.ini"), ini).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fairdb"))
        .arg("--data")
        .arg(&dir)
        .args(["--bind", "127.0.0.1:0", "--admin", "adm:first-secret"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    err.read_line(&mut line).unwrap();
    let at = line.find("http://").unwrap_or_else(|| panic!("no address in {line:?}"));
    let url = line[at..].split_whitespace().next().unwrap().to_string();
    let stderr = Arc::new(Mutex::new(line));
    let all = stderr.clone();
    std::thread::spawn(move || {
        for l in err.lines().map_while(Result::ok) {
            let mut all = all.lock().unwrap();
            all.push_str(&l);
            all.push('\n');
        }
    });
    Server {
        child,
        url,
        dir,
        stderr,
    }
}

type Login<'a> = Option<(&'a str, &'a str)>;
const ADMIN: Login = Some(("adm", "first-secret"));

fn call(s: &Server, method: &str, path: &str, login: Login, body: Option<Value>) -> u16 {
    let url = format!("{}{path}", s.url);
    let c = reqwest::blocking::Client::new();
    let mut r = c
        .request(method.parse().unwrap(), url)
        .header("x-couch-request-id", "req-1");
    if let Some((n, p)) = login {
        r = r.basic_auth(n, Some(p));
    }
    if let Some(b) = body {
        r = r.json(&b);
    }
    r.send().unwrap().status().as_u16()
}

fn lines(p: &Path) -> Vec<Value> {
    let t = std::fs::read_to_string(p).unwrap();
    t.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn who_did_what_is_in_the_audit_trail() {
    let s = start(
        "audit",
        "[log]\nwriter = file\nfile = server.log\nformat = json\nlevel = info\naudit_file = audit.log\n",
    );
    let user = json!({"_id": "org.couchdb.user:bob", "name": "bob", "type": "user",
                      "roles": ["lab"], "password": "second-secret"});
    let ddoc = json!({"_id": "_design/d", "views": {}});
    let session = |p: &str| Some(json!({"name": "adm", "password": p}));
    let set = "/_node/_local/_config";
    let steps: Vec<(&str, String, Login, Option<Value>, u16, &str, &str)> = vec![
        ("PUT", "/lab".into(), None, None, 401, "db_create", "lab"),
        ("PUT", "/lab".into(), ADMIN, None, 201, "db_create", "lab"),
        (
            "GET",
            "/lab".into(),
            Some(("adm", "third-secret")),
            None,
            401,
            "login",
            "adm",
        ),
        (
            "POST",
            "/_session".into(),
            None,
            session("fourth-secret"),
            401,
            "login",
            "adm",
        ),
        (
            "POST",
            "/_session".into(),
            None,
            session("first-secret"),
            200,
            "login",
            "adm",
        ),
        ("DELETE", "/_session".into(), ADMIN, None, 200, "logout", ""),
        (
            "PUT",
            "/_users/org.couchdb.user:bob".into(),
            ADMIN,
            Some(user),
            201,
            "user_set",
            "bob",
        ),
        (
            "PUT",
            "/lab/_security".into(),
            ADMIN,
            Some(json!({"members": {"names": ["bob"]}})),
            200,
            "security_set",
            "lab",
        ),
        (
            "POST",
            "/lab/_bulk_docs".into(),
            ADMIN,
            Some(json!({"docs": [{"_id": "x"}, ddoc]})),
            201,
            "design_set",
            "lab/_design/d",
        ),
        (
            "PUT",
            format!("{set}/jwt_keys/hmac:_default"),
            ADMIN,
            Some(json!("fifth-secret")),
            200,
            "config_set",
            "jwt_keys/hmac:_default",
        ),
        (
            "PUT",
            format!("{set}/admins/eve"),
            Some(("bob", "second-secret")),
            Some(json!("sixth-secret")),
            401,
            "config_set",
            "admins/eve",
        ),
        ("DELETE", "/lab".into(), ADMIN, None, 200, "db_delete", "lab"),
    ];
    for (method, path, login, body, status, ..) in &steps {
        let got = call(&s, method, path, *login, body.clone());
        // (a user without the right: 401 or 403, as CouchDB has it)
        assert!(
            got == *status || (*status == 401 && got == 403),
            "{method} {path}: {got}"
        );
    }
    // reads, and changes of data, are no news
    assert_eq!(call(&s, "GET", "/_all_dbs", ADMIN, None), 200);
    let trail = lines(&s.dir.join("audit.log"));
    let got: Vec<(&str, &str, bool)> = trail
        .iter()
        .map(|v| {
            let t = |k: &str| v[k].as_str().unwrap_or_default();
            (t("event"), t("target"), v["ok"].as_bool().unwrap())
        })
        .collect();
    let want: Vec<(&str, &str, bool)> = steps.iter().map(|s| (s.5, s.6, s.4 < 400)).collect();
    assert_eq!(got, want);
    let by = |i: usize| trail[i]["user"].as_str();
    assert_eq!((by(0), by(1), by(10)), (None, Some("adm"), Some("bob")));
    for v in &trail {
        assert_eq!(
            (&v["from"], &v["request_id"]),
            (&json!("127.0.0.1"), &json!("req-1")),
            "{v}"
        );
    }
    assert_eq!(
        (&trail[6]["roles"], &trail[6]["password_set"]),
        (&json!("lab"), &json!(true))
    );
    // the log has them too, and each request
    let log = lines(&s.dir.join("server.log"));
    let count = |k: &str| log.iter().filter(|v| v["kind"] == k).count();
    assert_eq!((count("audit"), count("request")), (steps.len(), steps.len() + 1));
    let last = log.iter().rfind(|v| v["kind"] == "request").unwrap();
    assert_eq!(
        (&last["user"], &last["path"], &last["status"]),
        (&json!("adm"), &json!("/_all_dbs"), &json!(200))
    );
    // where it goes is not changed from afar; the level is, at once
    for key in ["writer", "file", "audit_file"] {
        let path = format!("{set}/log/{key}");
        assert_eq!(call(&s, "PUT", &path, ADMIN, Some(json!("x"))), 403, "{key}");
        assert_eq!(call(&s, "DELETE", &path, ADMIN, None), 403, "{key}");
    }
    let level = format!("{set}/log/level");
    assert_eq!(call(&s, "PUT", &level, ADMIN, Some(json!("loud"))), 400);
    assert_eq!(call(&s, "PUT", &level, ADMIN, Some(json!("error"))), 200);
    let (n, trail) = (
        lines(&s.dir.join("server.log")).len(),
        lines(&s.dir.join("audit.log")).len(),
    );
    assert_eq!(call(&s, "PUT", "/quiet", ADMIN, None), 201);
    assert_eq!(lines(&s.dir.join("server.log")).len(), n);
    assert_eq!(lines(&s.dir.join("audit.log")).len(), trail + 1);
    // nothing secret in either
    for f in ["server.log", "audit.log"] {
        let t = std::fs::read_to_string(s.dir.join(f)).unwrap();
        assert!(!t.contains("-secret"), "{f}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(s.dir.join("audit.log")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn the_log_is_couchdbs_on_stderr() {
    let s = start("text", "");
    assert_eq!(call(&s, "PUT", "/a", ADMIN, None), 201);
    assert_eq!(call(&s, "GET", "/a", Some(("adm", "x\n[error] forged")), None), 401);
    assert_eq!(call(&s, "GET", "/a", ADMIN, None), 200);
    let mut t = String::new();
    for _ in 0..200 {
        t = s.stderr.lock().unwrap().clone();
        if t.contains("audit: login") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        t.lines()
            .all(|l| l.starts_with("[notice] 20") || l.starts_with("[warning] 20")),
        "{t}"
    );
    assert!(
        t.contains(" req-1 audit: db_create a by adm from 127.0.0.1 done 201\n"),
        "{t}"
    );
    assert!(
        t.contains(" req-1 audit: login adm by (nobody) from 127.0.0.1 refused 401\n"),
        "{t}"
    );
    // requests are not logged at this level
    assert!(!t.contains(" GET "), "{t}");
}

#[test]
fn a_log_that_cannot_be_is_refused_at_start() {
    let dir = std::env::temp_dir().join(format!("fairdb-logs-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (ini, says) in [
        ("[log]\naudit_file = no/such/dir/a.log\n", "a.log"),
        ("[log]\nwriter = printer\n", "printer"),
    ] {
        std::fs::write(dir.join("local.ini"), ini).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_fairdb"))
            .arg("--data")
            .arg(&dir)
            .args(["--bind", "127.0.0.1:0"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains(says));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
