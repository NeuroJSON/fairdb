//! Request bodies over raw sockets: none is held in memory for a client that may not send
//! it, nor for longer than it keeps coming, nor more of them than the budget.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const ADM: &str = "Authorization: Basic YWRtOnB3\r\n";

struct Server {
    child: Child,
    addr: String,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(name: &str, ini: &str) -> Server {
    let dir = std::env::temp_dir().join(format!("fairdb-bodies-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let conf = dir.join("t.ini");
    std::fs::write(&conf, ini).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fairdb"))
        .args(["--data", dir.join("data").to_str().unwrap()])
        .args(["--bind", "127.0.0.1:0", "--admin", "adm:pw"])
        .args(["--config", conf.to_str().unwrap()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("listening") {
        line.clear();
        assert!(err.read_line(&mut line).unwrap() > 0, "the server stopped");
    }
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut err, &mut std::io::sink());
    });
    let addr = line
        .split("http://")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap()
        .to_string();
    Server { child, addr, dir }
}

/// A request that says its body has `length` bytes, and sends only `body` so far.
fn begin(srv: &Server, method: &str, path: &str, headers: &str, length: usize, body: &[u8]) -> TcpStream {
    let mut s = TcpStream::connect(&srv.addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}Content-Type: application/json\r\n\
         Content-Length: {length}\r\n\r\n"
    )
    .unwrap();
    s.write_all(body).unwrap();
    s
}

fn answer(s: &mut TcpStream) -> String {
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn refused_before_the_body_is_sent() {
    let srv = start("early", "[cluster]\nsecret = s\n");
    let huge = 1 << 30;
    // the answers come though nothing of the bodies has
    let r = answer(&mut begin(&srv, "POST", "/_cluster/rpc/info", "", huge, b""));
    assert!(r.contains("without the cluster's signature"), "{r}");
    let forged = format!("x-fairdb-cluster-length: {huge}:00ff\r\n");
    let r = answer(&mut begin(&srv, "POST", "/_cluster/rpc/info", &forged, huge, b""));
    assert!(r.contains("without the cluster's signature"), "{r}");
    let wrong = "Authorization: Basic YWRtOm5v\r\n";
    let r = answer(&mut begin(&srv, "PUT", "/db/a", wrong, 200 << 20, b""));
    assert!(r.starts_with("HTTP/1.1 401"), "{r}");
    let r = answer(&mut begin(&srv, "PUT", "/db/a", ADM, huge, b""));
    assert!(r.starts_with("HTTP/1.1 413"), "{r}");
    // a node of its own takes no cluster calls at all
    let alone = start("alone", "");
    let r = answer(&mut begin(&alone, "POST", "/_cluster/rpc/info", "", huge, b""));
    assert!(r.contains("in no cluster"), "{r}");
}

#[test]
fn a_stalled_body_times_out() {
    let srv = start("stall", "[chttpd]\nbody_timeout = 1\n");
    let t = Instant::now();
    let r = answer(&mut begin(&srv, "POST", "/_session", "", 1000, b"{"));
    assert!(r.starts_with("HTTP/1.1 408"), "{r}");
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    // one that trickles too
    let mut s = begin(&srv, "POST", "/_session", "", 1000, b"{");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(4) && s.write_all(b" ").is_ok() {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(t.elapsed() < Duration::from_secs(4), "a trickled body was waited for");
    // a slow one that keeps coming is read, however long it takes
    let r = answer(&mut begin(&srv, "PUT", "/db", ADM, 0, b""));
    assert!(r.starts_with("HTTP/1.1 201"), "{r}");
    let doc = format!("{{\"t\": \"{}\"}}", "x".repeat(60_000));
    let mut s = begin(&srv, "PUT", "/db/slow", ADM, doc.len(), b"");
    for part in doc.as_bytes().chunks(5_000) {
        s.write_all(part).unwrap();
        std::thread::sleep(Duration::from_millis(250));
    }
    let r = answer(&mut s);
    assert!(r.starts_with("HTTP/1.1 201"), "{r}");
}

#[test]
fn bodies_share_a_budget() {
    let mib = 1usize << 20;
    let srv = start("budget", &format!("[chttpd]\nmax_request_memory = {}\n", 8 * mib));
    let part = vec![b' '; 3 * mib];
    // without credentials: a quarter of it
    let mut s = begin(&srv, "POST", "/_session", "", 4 * mib, b"");
    let _ = s.write_all(&part);
    let r = answer(&mut s);
    assert!(r.is_empty() || r.starts_with("HTTP/1.1 503"), "{r}");
    // two known clients hold almost all of theirs (6 MiB); 3 more do not fit...
    let a = begin(&srv, "POST", "/_session", ADM, 4 * mib, &part);
    let b = begin(&srv, "POST", "/_session", ADM, 4 * mib, &part);
    std::thread::sleep(Duration::from_millis(500));
    let doc = format!("{{\"t\": \"{}\"}}", "x".repeat(3 * mib));
    let put = |path: &str| {
        let mut s = begin(&srv, "PUT", path, ADM, doc.len(), b"");
        let _ = s.write_all(doc.as_bytes());
        answer(&mut s)
    };
    assert!(answer(&mut begin(&srv, "PUT", "/db", ADM, 0, b"")).starts_with("HTTP/1.1 201"));
    let r = put("/db/a");
    assert!(r.is_empty() || r.starts_with("HTTP/1.1 503"), "{r}");
    // ...small requests still do (a login)
    let login = br#"{"name":"adm","password":"pw"}"#;
    let r = answer(&mut begin(&srv, "POST", "/_session", "", login.len(), login));
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    // and it does once they are gone
    drop((a, b));
    std::thread::sleep(Duration::from_millis(500));
    let r = put("/db/a");
    assert!(r.starts_with("HTTP/1.1 201"), "{r}");
}
