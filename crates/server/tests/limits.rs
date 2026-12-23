//! Connections at once (`[chttpd] server_options` `{max, N}`) and idle connections closed,
//! HTTP/2 ones too: the server binary, over raw sockets.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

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
    let dir = std::env::temp_dir().join(format!("fairdb-limits-{}-{name}", std::process::id()));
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
        let mut sink = String::new();
        while err.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    let addr = line
        .split("http://")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap()
        .to_string();
    Server { child, addr, dir }
}

/// A connection that has sent one request: the head of the answer, if one came within `wait`.
fn request(addr: &str, wait: Duration) -> (TcpStream, Option<String>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(b"GET /_up HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    s.set_read_timeout(Some(wait)).unwrap();
    let mut buf = [0u8; 512];
    let head = match s.read(&mut buf) {
        Ok(n) if n > 0 => Some(String::from_utf8_lossy(&buf[..n]).to_string()),
        _ => None,
    };
    (s, head)
}

#[test]
fn at_the_limit_new_clients_wait() {
    let srv = start("max", "[chttpd]\nserver_options = [{recbuf, undefined}, {max, 2}]\n");
    let (a, ha) = request(&srv.addr, Duration::from_secs(10));
    let (_b, hb) = request(&srv.addr, Duration::from_secs(10));
    assert!(ha.unwrap().starts_with("HTTP/1.1 200"));
    assert!(hb.unwrap().starts_with("HTTP/1.1 200"));
    // a third waits while both stay open...
    let (mut c, hc) = request(&srv.addr, Duration::from_millis(800));
    assert_eq!(hc, None, "served beyond the limit");
    // ...and is served once one closes
    drop(a);
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut buf = [0u8; 512];
    let n = c.read(&mut buf).unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
}

/// Reads until the server closes; how long that took.
fn until_closed(s: &mut TcpStream, most: Duration) -> Option<Duration> {
    let t = Instant::now();
    s.set_read_timeout(Some(most)).unwrap();
    let mut buf = [0u8; 1024];
    loop {
        match s.read(&mut buf) {
            Ok(0) => return Some(t.elapsed()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return Some(t.elapsed()),
            Err(_) => return None,
        }
        if t.elapsed() > most {
            return None;
        }
    }
}

#[test]
fn idle_connections_close() {
    let srv = start("idle", "[chttpd]\nheader_timeout = 2\n");
    // HTTP/1.1 kept alive after a request
    let (mut s, h) = request(&srv.addr, Duration::from_secs(10));
    assert!(h.unwrap().starts_with("HTTP/1.1 200"));
    let took = until_closed(&mut s, Duration::from_secs(15)).expect("an idle HTTP/1.1 connection stayed open");
    assert!(took < Duration::from_secs(10), "{took:?}");
    // HTTP/2 (prior knowledge): the preface and empty settings, then nothing
    let mut s = TcpStream::connect(&srv.addr).unwrap();
    s.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").unwrap();
    s.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).unwrap();
    let took = until_closed(&mut s, Duration::from_secs(15)).expect("an idle HTTP/2 connection stayed open");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[test]
fn a_long_answer_is_not_idle() {
    let srv = start("feed", "[chttpd]\nheader_timeout = 1\n");
    let mut s = TcpStream::connect(&srv.addr).unwrap();
    // adm:pw
    s.write_all(
        b"GET /_users/_changes?feed=continuous&heartbeat=300 HTTP/1.1\r\nHost: x\r\nAuthorization: Basic YWRtOnB3\r\n\r\n",
    )
    .unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let t = Instant::now();
    let mut buf = [0u8; 1024];
    // heartbeats keep coming well past the idle time
    while t.elapsed() < Duration::from_secs(4) {
        let n = s.read(&mut buf).expect("the feed stopped");
        assert!(n > 0, "the feed was closed after {:?}", t.elapsed());
    }
}
