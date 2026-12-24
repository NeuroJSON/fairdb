//! HTTPS (`[ssl]`, `--ssl-cert`): the server binary over TLS, with certificates made here.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};

/// A CA, and certificates it signs.
struct Ca {
    cert: rcgen::Certificate,
    key: rcgen::KeyPair,
}

impl Ca {
    fn new() -> Ca {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::new(Vec::new()).unwrap();
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        p.distinguished_name.push(rcgen::DnType::CommonName, "test CA");
        Ca {
            cert: p.self_signed(&key).unwrap(),
            key,
        }
    }

    /// A certificate for `names`, and its key.
    fn sign(&self, names: &[&str], serial: u64) -> (rcgen::Certificate, rcgen::KeyPair) {
        let key = rcgen::KeyPair::generate().unwrap();
        let mut p = rcgen::CertificateParams::new(names.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        p.serial_number = Some(serial.into());
        (p.signed_by(&key, &self.cert, &self.key).unwrap(), key)
    }
}

struct Server {
    child: Child,
    http: String,
    https: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts the server, and reads its addresses from what it says at start (its stderr kept
/// read after, so that it can go on writing).
fn start(dir: &Path, extra: &[&str]) -> Server {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fairdb"))
        .args([
            "--data",
            dir.join("data").to_str().unwrap(),
            "--bind",
            "127.0.0.1:0",
            "--admin",
            "adm:pw",
        ])
        .args(["--ssl-port", "0"])
        .args(extra)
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
    let addr = |scheme: &str| {
        line.split(scheme)
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .unwrap_or_else(|| panic!("no {scheme} in {line:?}"))
            .to_string()
    };
    Server {
        http: addr("http://"),
        https: addr("https://"),
        child,
    }
}

fn client(ca: &Ca, alpn: &[&[u8]], identity: Option<(&rcgen::Certificate, &rcgen::KeyPair)>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(ca.cert.der().clone()).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let b = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots);
    let mut c = match identity {
        Some((cert, key)) => b
            .with_client_auth_cert(
                vec![cert.der().clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap(),
        None => b.with_no_client_auth(),
    };
    c.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Arc::new(c)
}

/// A TLS connection, its handshake done.
fn connect(
    addr: &str,
    config: Arc<ClientConfig>,
) -> std::io::Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    let tcp = TcpStream::connect(addr)?;
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    let conn = rustls::ClientConnection::new(config, ServerName::try_from("localhost").unwrap()).unwrap();
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(tls)
}

/// One HTTP/1.1 request over `io`; the whole response.
fn exchange(mut io: impl Read + Write, method: &str, path: &str, headers: &str, body: &str) -> String {
    // a server that refuses the client's certificate may have closed already (in TLS 1.3 the
    // client's handshake ends before the server looks at it): then there is no response
    let _ = write!(
        io,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut out = Vec::new();
    // a peer that closes without close_notify still gave its response
    let _ = io.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn https(addr: &str, ca: &Ca, method: &str, path: &str, body: &str) -> String {
    let tls = connect(addr, client(ca, &[b"http/1.1"], None)).unwrap();
    exchange(tls, method, path, "Authorization: Basic YWRtOnB3\r\n", body)
}

fn http(addr: &str, path: &str) -> String {
    exchange(
        TcpStream::connect(addr).unwrap(),
        "GET",
        path,
        "Authorization: Basic YWRtOnB3\r\n",
        "",
    )
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fairdb-https-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_pair(dir: &Path, cert: &rcgen::Certificate, key: &rcgen::KeyPair) -> (String, String) {
    let (c, k) = (dir.join("cert.pem"), dir.join("key.pem"));
    // replaced whole, as certbot does, so a reader never sees half a file
    std::fs::write(dir.join("cert.tmp"), cert.pem()).unwrap();
    std::fs::write(dir.join("key.tmp"), key.serialize_pem()).unwrap();
    std::fs::rename(dir.join("key.tmp"), &k).unwrap();
    std::fs::rename(dir.join("cert.tmp"), &c).unwrap();
    (c.to_str().unwrap().into(), k.to_str().unwrap().into())
}

fn peer_cert(addr: &str, ca: &Ca) -> CertificateDer<'static> {
    let tls = connect(addr, client(ca, &[], None)).unwrap();
    tls.conn.peer_certificates().unwrap()[0].clone().into_owned()
}

#[test]
fn serves_https_next_to_http() {
    let dir = temp("serve");
    let ca = Ca::new();
    let (cert, key) = ca.sign(&["localhost"], 1);
    let (c, k) = write_pair(&dir, &cert, &key);
    let ini = dir.join("ssl.ini");
    std::fs::write(
        &ini,
        "[ssl]\nreload_interval = 1\nciphers = \"ECDHE-RSA-AES256-GCM-SHA384\"\n",
    )
    .unwrap();
    let s = start(
        &dir,
        &["--config", ini.to_str().unwrap(), "--ssl-cert", &c, "--ssl-key", &k],
    );
    // both answer, the same server
    let r = https(&s.https, &ca, "GET", "/", "");
    assert!(r.starts_with("HTTP/1.1 200") && r.contains("\"couchdb\""), "{r}");
    assert!(http(&s.http, "/_up").contains("\"ok\""));
    assert!(https(&s.https, &ca, "PUT", "/db", "").starts_with("HTTP/1.1 201"));
    assert!(http(&s.http, "/_all_dbs").contains("\"db\""));
    // a session cookie set over TLS is Secure; over plain HTTP it is not
    let login = r#"{"name":"adm","password":"pw"}"#;
    let r = https(&s.https, &ca, "POST", "/_session", login);
    assert!(
        r.lines()
            .any(|l| l.starts_with("set-cookie:") && l.ends_with("; Secure")),
        "{r}"
    );
    let r = exchange(TcpStream::connect(&s.http).unwrap(), "POST", "/_session", "", login);
    assert!(r.contains("set-cookie:") && !r.contains("Secure"), "{r}");
    // HTTP/2 when the client offers it
    let tls = connect(&s.https, client(&ca, &[b"h2", b"http/1.1"], None)).unwrap();
    assert_eq!(tls.conn.alpn_protocol(), Some(&b"h2"[..]));
    drop(tls);
    // plain HTTP spoken to the TLS port is refused, not served
    let r = exchange(TcpStream::connect(&s.https).unwrap(), "GET", "/", "", "");
    assert!(!r.contains("couchdb"), "{r}");
    // a renewed certificate is served without a restart
    assert_eq!(peer_cert(&s.https, &ca), *cert.der());
    let (renewed, rkey) = ca.sign(&["localhost"], 2);
    write_pair(&dir, &renewed, &rkey);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while peer_cert(&s.https, &ca) != *renewed.der() {
        assert!(
            std::time::Instant::now() < deadline,
            "the renewed certificate was never served"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // a broken renewal keeps the certificate before
    std::fs::write(dir.join("key.pem"), "not a key").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(peer_cert(&s.https, &ca), *renewed.der());
    // a clean stop with both listeners
    #[cfg(unix)]
    {
        let mut s = s;
        assert!(Command::new("kill")
            .args(["-INT", &s.child.id().to_string()])
            .status()
            .unwrap()
            .success());
        assert!(s.child.wait().unwrap().success());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn client_certificates() {
    let dir = temp("clients");
    let ca = Ca::new();
    let (cert, key) = ca.sign(&["localhost"], 1);
    let (c, k) = write_pair(&dir, &cert, &key);
    std::fs::write(dir.join("ca.pem"), ca.cert.pem()).unwrap();
    let (user, user_key) = ca.sign(&["client"], 3);
    let other = Ca::new();
    let (stranger, stranger_key) = other.sign(&["client"], 4);
    for required in [false, true] {
        let ini = dir.join("ssl.ini");
        std::fs::write(
            &ini,
            format!(
                "[ssl]\nenable = true\ncert_file = {c}\nkey_file = {k}\ncacert_file = {}\n\
                 verify_ssl_certificates = true\nfail_if_no_peer_cert = {required}\n",
                dir.join("ca.pem").display()
            ),
        )
        .unwrap();
        let s = start(&dir, &["--config", ini.to_str().unwrap()]);
        let ok = |id: Option<(&rcgen::Certificate, &rcgen::KeyPair)>| {
            connect(&s.https, client(&ca, &[b"http/1.1"], id))
                .map(|tls| exchange(tls, "GET", "/_up", "", "").contains("\"ok\""))
                .unwrap_or(false)
        };
        assert!(ok(Some((&user, &user_key))), "required: {required}");
        // a certificate of another CA never passes; none passes unless one is required
        assert!(!ok(Some((&stranger, &stranger_key))), "required: {required}");
        assert_eq!(ok(None), !required);
        drop(s);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn redirect_spares_this_machine() {
    let dir = temp("redirect");
    let ca = Ca::new();
    let (cert, key) = ca.sign(&["localhost"], 1);
    let (c, k) = write_pair(&dir, &cert, &key);
    let s = start(&dir, &["--ssl-cert", &c, "--ssl-key", &k, "--ssl-redirect"]);
    // from loopback, plain HTTP is still served (the redirect itself is unit tested)
    assert!(http(&s.http, "/_up").contains("\"ok\""));
    assert!(https(&s.https, &ca, "GET", "/_up", "").contains("\"ok\""));
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bad_settings_stop_the_start() {
    let dir = temp("bad");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fairdb"))
            .args(["--data", dir.join("data").to_str().unwrap(), "--bind", "127.0.0.1:0"])
            .args(args)
            .output()
            .unwrap()
    };
    let ini = |name: &str, text: &str| {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.to_str().unwrap().to_string()
    };
    let cases: Vec<(Vec<String>, i32, &str)> = vec![
        (
            vec!["--ssl-cert".into(), "/no/cert.pem".into()],
            2,
            "PEM certificates are missing",
        ),
        (
            vec!["--config".into(), ini("a.ini", "[ssl]\nenable = true\n")],
            2,
            "PEM certificates are missing",
        ),
        (
            vec!["--config".into(), ini("b.ini", "[ssl]\ntls_versions = [tlsv1]\n")],
            2,
            "obsolete",
        ),
        (
            vec![
                "--ssl-cert".into(),
                "/no/cert.pem".into(),
                "--ssl-key".into(),
                "/no/key.pem".into(),
            ],
            1,
            "cannot read /no/cert.pem",
        ),
        (vec!["--ssl-port".into(), "x".into()], 2, "bad --ssl-port"),
    ];
    for (args, code, msg) in cases {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run(&args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {err}");
        assert!(err.contains(msg), "{args:?}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
