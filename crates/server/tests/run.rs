//! The server binary: starts, answers, and stops cleanly on SIGINT (on Unix).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

fn get(addr: &str, path: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Basic YWRtOnB3\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn serves_and_shuts_down() {
    let dir = std::env::temp_dir().join(format!("lounge-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut child = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args([
            "--data",
            dir.to_str().unwrap(),
            "--bind",
            "127.0.0.1:0",
            "--admin",
            "adm:pw",
        ])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    err.read_line(&mut line).unwrap();
    let addr = line
        .split("http://")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .unwrap_or_else(|| panic!("no address in {line:?}"))
        .to_string();
    assert!(get(&addr, "/_up").contains("\"ok\""));
    // the system databases are made at startup
    let dbs = get(&addr, "/_all_dbs");
    assert!(dbs.contains("_users") && dbs.contains("_replicator"), "{dbs}");
    // a second server cannot take the same address
    let out = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args(["--data", dir.to_str().unwrap(), "--bind", &addr])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot listen"));
    // a clean stop on SIGINT where there are signals; elsewhere the process is ended
    #[cfg(unix)]
    {
        let ok = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(ok.success());
        let status = child.wait().unwrap();
        assert!(status.success(), "{status:?}");
        // and on SIGTERM, as service managers stop it
        let (mut child, addr) = start(&dir, &["--admin", "adm:pw"]);
        assert!(get(&addr, "/_up").contains("\"ok\""));
        let ok = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(ok.success());
        let status = child.wait().unwrap();
        assert!(status.success(), "{status:?}");
    }
    #[cfg(not(unix))]
    {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    // a data directory that cannot be made
    let file = dir.join("afile");
    std::fs::File::create(&file).unwrap().write_all(b"x").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args(["--data", file.join("sub").to_str().unwrap(), "--bind", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let out = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .arg("--help")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    std::fs::remove_dir_all(&dir).unwrap();
}

fn send(addr: &str, method: &str, path: &str, body: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Basic YWRtOnB3\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

/// Found by PouchDB's tests: a history of thousands of revisions crashed the server with a
/// stack overflow. With `_revs_limit` raised above it, the tree really is that deep: the
/// server's threads have the stack for it.
#[test]
fn deep_revision_trees() {
    let dir = std::env::temp_dir().join(format!("lounge-deep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut child = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args([
            "--data",
            dir.to_str().unwrap(),
            "--bind",
            "127.0.0.1:0",
            "--admin",
            "adm:pw",
        ])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    err.read_line(&mut line).unwrap();
    let addr = line
        .split("http://")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .unwrap()
        .to_string();
    assert!(send(&addr, "PUT", "/deep", "").contains("201"));
    assert!(send(&addr, "PUT", "/deep/_revs_limit", "6000").contains("200"));
    let ids: Vec<String> = (0..5000).map(|i| format!("\"{i:032x}\"")).collect();
    let body = format!(
        "{{\"new_edits\":false,\"docs\":[{{\"_id\":\"doc\",\"_revisions\":{{\"start\":5000,\"ids\":[{}]}}}}]}}",
        ids.join(",")
    );
    let r = send(&addr, "POST", "/deep/_bulk_docs", &body);
    assert!(r.contains("201"), "{r}");
    let r = send(&addr, "GET", "/deep/doc?revs=true&revs_info=true", "");
    assert!(
        r.contains("200 OK") && r.contains(&format!("{:032x}", 4999)),
        "{}",
        &r[..200.min(r.len())]
    );
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

fn start(dir: &std::path::Path, extra: &[&str]) -> (std::process::Child, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args(["--data", dir.to_str().unwrap(), "--bind", "127.0.0.1:0"])
        .args(extra)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    err.read_line(&mut line).unwrap();
    let addr = line
        .split("http://")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .unwrap_or_else(|| panic!("no address in {line:?}"))
        .to_string();
    (child, addr)
}

/// No admin: only on this machine's addresses, unless `--admin-party` asks for it.
#[test]
fn admin_party_only_on_loopback() {
    let dir = std::env::temp_dir().join(format!("lounge-party-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args(["--data", dir.to_str().unwrap(), "--bind", "0.0.0.0:0"])
        .env_remove("LOUNGEDB_ADMINS")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--admin-party"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_loungedb"))
        .args(["--data", dir.to_str().unwrap(), "--bind", "0.0.0.0:0", "--admin-party"])
        .env_remove("LOUNGEDB_ADMINS")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("admin party"), "{line}");
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `/_node/_local/_config` changes are saved in `<data dir>/local.ini` and read at the next
/// start: an admin made through it (as Fauxton's setup makes one) still is one.
#[test]
fn config_changes_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("lounge-conf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut child, addr) = start(&dir, &["--admin", "adm:pw"]);
    let r = send(&addr, "PUT", "/_node/_local/_config/admins/neo", "\"secret\"");
    assert!(r.contains("200 OK"), "{r}");
    let r = send(&addr, "PUT", "/_node/_local/_config/uuids/algorithm", "\"random\"");
    assert!(r.contains("200 OK"), "{r}");
    child.kill().unwrap();
    child.wait().unwrap();
    let ini = std::fs::read_to_string(dir.join("local.ini")).unwrap();
    assert!(ini.contains("[admins]\nneo = -pbkdf2"), "{ini}");
    // the new admin, without the command line's
    let (mut child, addr) = start(&dir, &[]);
    let mut s = TcpStream::connect(&addr).unwrap();
    // neo:secret
    write!(
        s,
        "GET /_node/_local/_config/uuids/algorithm HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
         Authorization: Basic bmVvOnNlY3JldA==\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.contains("200 OK") && out.contains("\"random\""), "{out}");
    // anonymous requests are no admin's any more
    assert!(get_anonymous(&addr, "/_all_dbs").contains("401"));
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

fn get_anonymous(addr: &str, path: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}
