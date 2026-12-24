//! The page cache budget of a running server: shared by its files, given back when they
//! close, and changed at runtime. (A process of its own: the budget is the process's.)

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MB: u64 = 1 << 20;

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

impl Server {
    fn start(ini: &str) -> Server {
        let dir = std::env::temp_dir().join(format!("fairdb-cache-{}", std::process::id()));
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

    fn req(&self, method: &str, path: &str, body: &str) -> String {
        let mut s = TcpStream::connect(&self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
             Authorization: Basic YWRtOnB3\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 2"), "{method} {path}: {out}");
        out
    }

    /// (size, granted, files), as `_prometheus` gives them.
    fn cache(&self) -> (u64, u64, u64) {
        let text = self.req("GET", "/_node/_local/_prometheus", "");
        let get = |name: &str| -> u64 {
            let line = text
                .lines()
                .find(|l| l.strip_prefix(name).is_some_and(|r| r.starts_with(' ')));
            line.unwrap().split(' ').nth(1).unwrap().parse().unwrap()
        };
        (
            get("fairdb_page_cache_size_bytes"),
            get("fairdb_page_cache_granted_bytes"),
            get("fairdb_page_cache_files"),
        )
    }
}

#[test]
fn files_share_the_page_cache() {
    let srv = Server::start("[fairdb]\ncache_size = 67108864\ncache_size_per_file = 4194304\n");
    // (the system databases are open too; the usage counts, opened a few seconds from the
    // start on their own, are opened here)
    srv.req("PUT", "/first", "");
    srv.req("GET", "/first/_stats", "");
    let (size, before, files) = srv.cache();
    assert_eq!(size, 64 * MB);
    assert!((1..=8).contains(&files), "{files}");
    assert!(before <= files * 4 * MB);

    // every database and view index has a share, together within the budget (and the least
    // shares past it)
    let n = 40;
    for i in 0..n {
        srv.req("PUT", &format!("/d{i}"), "");
        srv.req("PUT", &format!("/d{i}/x"), "{\"n\": 1}");
        let ddoc = "{\"views\": {\"v\": {\"map\": \"function(d) { emit(d.n); }\"}}}";
        srv.req("PUT", &format!("/d{i}/_design/v"), ddoc);
        assert!(srv
            .req("GET", &format!("/d{i}/_design/v/_view/v"), "")
            .contains("\"total_rows\":1"));
    }
    let (_, granted, open) = srv.cache();
    assert_eq!(open, files + 2 * n);
    assert!(granted > 32 * MB && granted <= 64 * MB + open * MB, "{granted}");

    // the shares of deleted databases come back
    for i in 0..n {
        srv.req("DELETE", &format!("/d{i}"), "");
    }
    let end = Instant::now() + Duration::from_secs(20);
    while srv.cache() != (size, before, files) {
        assert!(
            Instant::now() < end,
            "{:?} is not {:?}",
            srv.cache(),
            (size, before, files)
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // a change applies to the files opened from then on
    srv.req("PUT", "/_node/_local/_config/fairdb/cache_size_per_file", "\"2097152\"");
    srv.req("PUT", "/later", "");
    assert_eq!(srv.cache(), (size, before + 2 * MB, files + 1));
    srv.req("PUT", "/_node/_local/_config/fairdb/cache_size", "\"0\"");
    srv.req("PUT", "/last", "");
    assert_eq!(srv.cache(), (0, before + 3 * MB, files + 2));
}
