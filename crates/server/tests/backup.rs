//! Backups and kills (SIGKILL): a server killed while it makes a backup leaves either a whole
//! backup or none, starts again, and clears what was left; `fairdb restore` checks a backup
//! and makes a data directory of it, on which a server serves what the backup has.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(data: &Path, ini: &Path) -> (Server, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fairdb"))
        .arg("--config")
        .arg(ini)
        .arg("--data")
        .arg(data)
        .args(["--bind", "127.0.0.1:0", "--admin", "adm:pw"])
        .stdout(Stdio::null())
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
    std::thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
    (Server(child), addr)
}

/// One request on its own connection: its status and JSON (`None`: no whole answer).
fn request(addr: &str, method: &str, path: &str, body: &str) -> Option<(u16, Value)> {
    let mut s = TcpStream::connect(addr).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(120))).ok()?;
    let head = format!(
        "{method} {path} HTTP/1.0\r\nHost: x\r\nAuthorization: Basic YWRtOnB3\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(head.as_bytes()).ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let status = std::str::from_utf8(&raw[..end])
        .ok()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some((status, serde_json::from_slice(&raw[end + 4..]).ok()?))
}

fn ok(addr: &str, method: &str, path: &str, body: &str) -> Value {
    let (s, v) = request(addr, method, path, body).unwrap_or_else(|| panic!("no answer to {method} {path}"));
    assert!((200..300).contains(&s), "{method} {path}: {s} {v}");
    v
}

fn restore(args: &[&std::ffi::OsStr]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fairdb"))
        .arg("restore")
        .args(args)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&text).into_owned())
}

fn names(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

fn is_partial(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "partial")
}

#[test]
fn a_killed_backup_is_whole_or_not_there() {
    let dir = std::env::temp_dir().join(format!("fairdb-killed-backup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (data, backups, ini) = (dir.join("data"), dir.join("backups"), dir.join("b.ini"));
    std::fs::write(&ini, format!("[backup]\ndir = {}\n", backups.display())).unwrap();
    let (mut server, mut addr) = start(&data, &ini);
    for (db, q) in [("one", 1), ("four", 4)] {
        ok(&addr, "PUT", &format!("/{db}?q={q}"), "");
        for b in 0..5 {
            let docs: Vec<Value> = (0..200)
                .map(|i| json!({"_id": format!("d{b}-{i}"), "n": i, "pad": "p".repeat(i * 100)}))
                .collect();
            ok(
                &addr,
                "POST",
                &format!("/{db}/_bulk_docs"),
                &json!({"docs": docs}).to_string(),
            );
        }
    }
    let mut cut = 0;
    for wait in [0, 5, 20, 60, 150] {
        ok(&addr, "POST", "/_backup", "{}");
        // from when its directory is there
        for _ in 0..2000 {
            if names(&backups).iter().any(|p| is_partial(p)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(wait));
        drop(server);
        for p in names(&backups) {
            if is_partial(&p) {
                cut += 1;
                let (done, text) = restore(&[p.as_ref(), "--data".as_ref(), dir.join("never").as_ref()]);
                // (killed between its list and its name, it is whole)
                assert!(done == p.join("BACKUP.json").exists(), "{text}");
                let _ = std::fs::remove_dir_all(dir.join("never"));
            } else {
                let (done, text) = restore(&[p.as_ref(), "--check".as_ref()]);
                assert!(done, "{text}");
            }
        }
        (server, addr) = start(&data, &ini);
        assert_eq!(ok(&addr, "GET", "/four", "")["doc_count"], 1000);
    }
    assert!(cut > 0, "no backup was cut short");
    let made = ok(&addr, "POST", "/_backup", r#"{"wait": true}"#);
    assert!(
        !names(&backups).iter().any(|p| is_partial(p)),
        "what was left is cleared"
    );
    let want: Vec<Value> = ["one", "four"]
        .iter()
        .map(|db| ok(&addr, "GET", &format!("/{db}/_all_docs?include_docs=true"), ""))
        .collect();
    drop(server);

    let at = backups.join(made["backup"].as_str().unwrap());
    let new = dir.join("new");
    let (done, text) = restore(&[at.as_ref(), "--data".as_ref(), new.as_ref()]);
    assert!(done, "{text}");
    let (server, addr) = start(&new, &ini);
    for (db, want) in ["one", "four"].iter().zip(&want) {
        assert_eq!(
            &ok(&addr, "GET", &format!("/{db}/_all_docs?include_docs=true"), ""),
            want
        );
    }
    drop(server);
    // not over a directory in use; and no guess at what was meant
    assert!(!restore(&[at.as_ref(), "--data".as_ref(), data.as_ref()]).0);
    assert!(restore(&[at.as_ref()]).1.contains("usage"));
    std::fs::remove_dir_all(&dir).unwrap();
}
