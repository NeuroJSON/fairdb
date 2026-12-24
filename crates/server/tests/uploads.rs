//! Large attachments and the server as a process: killed (SIGKILL) while they come, it has
//! each of them whole or not at all, and compaction removes the rest; and it needs far less
//! memory than they are long.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::Value;

const MB: usize = 1 << 20;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(data: &Path) -> (Server, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fairdb"))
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

/// One request on its own connection: status and body; `None` when the server is gone.
fn request(addr: &str, method: &str, path: &str, ct: &str, body: &[u8]) -> Option<(u16, Vec<u8>)> {
    let mut s = TcpStream::connect(addr).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(120))).ok()?;
    let head = format!(
        "{method} {path} HTTP/1.0\r\nHost: x\r\nAuthorization: Basic YWRtOnB3\r\n\
         Content-Type: {ct}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).ok()?;
    s.write_all(body).ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..end]).ok()?;
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    Some((status, raw.split_off(end + 4)))
}

fn ok(addr: &str, method: &str, path: &str) -> Value {
    let (s, b) = request(addr, method, path, "application/json", b"").expect("an answer");
    assert!((200..300).contains(&s), "{method} {path}: {s}");
    serde_json::from_slice(&b).unwrap()
}

fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(n);
    out
}

const BIN: &str = "application/octet-stream";

#[test]
fn an_upload_cut_by_a_kill_is_whole_or_not_there() {
    let dir = std::env::temp_dir().join(format!("fairdb-uploads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut server, mut addr) = start(&dir);
    ok(&addr, "PUT", "/d?q=1");
    let (mut whole, mut cut) = (0, 0);
    let len = 24 * MB;
    let mut done: Vec<(String, u64)> = Vec::new();
    for (round, wait) in [30, 120, 300, 600, 1200].into_iter().enumerate() {
        let writers: Vec<_> = (0..3u64)
            .map(|w| {
                let addr = addr.clone();
                let seed = round as u64 * 10 + w;
                std::thread::spawn(move || {
                    let path = format!("/d/u{seed}/f");
                    let r = request(&addr, "PUT", &path, BIN, &noise(len, seed));
                    (path, seed, r.is_some_and(|(s, _)| s == 201))
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(wait));
        drop(server);
        let results: Vec<_> = writers.into_iter().map(|w| w.join().unwrap()).collect();
        (server, addr) = start(&dir);
        for (path, seed, acked) in results {
            let (s, b) = request(&addr, "GET", &path, BIN, b"").unwrap();
            match s {
                200 => {
                    assert!(b == noise(len, seed), "{path} is not what was sent");
                    done.push((path, seed));
                    whole += 1;
                }
                404 => {
                    assert!(!acked, "{path} was acknowledged, and is gone");
                    cut += 1;
                }
                s => panic!("{path}: {s}"),
            }
        }
    }
    eprintln!("{whole} whole, {cut} cut");
    assert!(cut > 0, "no upload was cut");
    // what is left of the others goes
    ok(&addr, "POST", "/d/_compact");
    let mut file = 0;
    for _ in 0..600 {
        let i = ok(&addr, "GET", "/d");
        file = i["sizes"]["file"].as_u64().unwrap() as usize;
        if i["compact_running"] == Value::Bool(false) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(file < whole * len + 6 * MB, "{file} bytes for {whole} attachments");
    for (path, seed) in done {
        let (_, b) = request(&addr, "GET", &path, BIN, b"").unwrap();
        assert!(b == noise(len, seed), "{path} after the compaction");
    }
    drop(server);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_large_attachment_needs_little_memory() {
    let dir = std::env::temp_dir().join(format!("fairdb-uploads-mem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (server, addr) = start(&dir);
    ok(&addr, "PUT", "/d?q=1");
    // (past the 256 MB a request in memory may be)
    let data = noise(400 * MB, 5);
    let (s, b) = request(&addr, "PUT", "/d/big/f", BIN, &data).unwrap();
    assert_eq!(s, 201, "{}", String::from_utf8_lossy(&b));
    let (s, b) = request(&addr, "GET", "/d/big/f", BIN, b"").unwrap();
    assert!(s == 200 && b == data);
    let status = std::fs::read_to_string(format!("/proc/{}/status", server.0.id())).unwrap();
    let peak = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    let peak: usize = peak.trim().trim_end_matches(" kB").parse().unwrap();
    eprintln!("peak {} MB", peak >> 10);
    assert!(peak >> 10 < 300, "{} MB", peak >> 10);
    drop(server);
    std::fs::remove_dir_all(&dir).unwrap();
}
