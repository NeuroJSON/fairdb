//! The fairdb server.
//!
//! ```text
//! fairdb [--config FILE.ini]... [--data DIR] [--bind ADDR] [--admin NAME:PASSWORD]... [--log]
//!          [--admin-party] [--ssl-cert FILE --ssl-key FILE [--ssl-port N] [--ssl-redirect]]
//! fairdb restore BACKUP (--data NEWDIR | --check)
//! ```
//!
//! Defaults: `--data ./data`, `--bind 127.0.0.1:5984`. Admins also come from
//! `FAIRDB_ADMINS` (`name:password,name:password`). Without any admin, the server runs as
//! an "admin party" (every request is an admin's), which it does only on a loopback address
//! unless `--admin-party` is given.
//!
//! Config files are CouchDB-style ini, read in order (later ones win, options after them
//! win over them), then `<data dir>/local.ini`, where `/_node/_local/_config` saves its
//! changes. Read at startup: `[admins]`, `[chttpd] bind_address port max_http_request_size
//! require_valid_user header_timeout server_options max_connections_per_ip` (see the `limits`
//! module), `[couchdb] database_dir max_document_size node_name
//! default_security`, `[chttpd_auth] iterations public_fields`, `[log]` (see the `logs`
//! module; `--log`, or the level `info`, logs requests), `[ssl]` (HTTPS, see the `tls` module; `--ssl-cert` and `--ssl-key`
//! turn it on); every other setting is read by the server as it runs.

mod limits;
mod logs;
mod tls;

use std::net::SocketAddr;
use std::path::PathBuf;

use fairdb_http::{router, Config, Couch};

/// mimalloc: requests allocate much (parsed bodies, rows, JSON text), and it does so
/// faster than the system allocator (loading ~110k → ~150k docs/s here).
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const USAGE: &str = "usage: fairdb [--config FILE.ini]... [--data DIR] [--bind ADDR] [--admin NAME:PASSWORD]... \
                     [--log] [--admin-party] [--ssl-cert FILE --ssl-key FILE [--ssl-port N] [--ssl-redirect]]\n       \
                     fairdb restore BACKUP (--data NEWDIR | --check)";

/// `[section]` and `key = value` lines; `;` and `#` start comments.
fn parse_ini(text: &str) -> Result<Vec<(String, String, String)>, String> {
    let mut out = Vec::new();
    let mut section = String::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            section = rest
                .strip_suffix(']')
                .ok_or_else(|| format!("line {}: bad section header", n + 1))?
                .trim()
                .to_string();
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("line {}: expected key = value", n + 1))?;
        out.push((section.clone(), k.trim().to_string(), v.trim().to_string()));
    }
    Ok(out)
}

/// Applies ini settings; returns the bind address parts they give.
fn apply_ini(
    config: &mut Config,
    host: &mut String,
    port: &mut u16,
    entries: &[(String, String, String)],
) -> Result<(), String> {
    let bool_of = |v: &str| matches!(v, "true" | "1" | "yes");
    for (sec, k, v) in entries {
        let num = || v.parse::<u64>().map_err(|_| format!("[{sec}] {k}: not a number: {v}"));
        match (sec.as_str(), k.as_str()) {
            ("admins", name) => {
                config.admins.retain(|(n, _)| n != name);
                config.admins.push((name.to_string(), v.clone()));
            }
            ("chttpd", "bind_address") => *host = v.clone(),
            ("chttpd", "port") => *port = num()? as u16,
            ("chttpd", "max_http_request_size") => config.max_http_request_size = num()? as usize,
            ("chttpd", "require_valid_user") => config.require_valid_user = bool_of(v),
            ("couchdb", "database_dir") => config.data_dir = Some(PathBuf::from(v)),
            ("couchdb", "node_name") => config.node_name = v.clone(),
            ("couchdb", "default_security") => config.default_security = v.clone(),
            ("couchdb", "max_document_size") => config.max_document_size = num()? as usize,
            ("chttpd_auth", "iterations") => config.iterations = num()?,
            ("chttpd_auth", "public_fields") => {
                config.public_fields = v
                    .split(',')
                    .map(|f| f.trim().to_string())
                    .filter(|f| !f.is_empty())
                    .collect()
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_admin(s: &str) -> Result<(String, String), String> {
    match s.split_once(':') {
        Some((n, p)) if !n.is_empty() => Ok((n.to_string(), p.to_string())),
        _ => Err(format!("bad admin {s:?}: expected NAME:PASSWORD")),
    }
}

/// The settings from the command line (and `FAIRDB_ADMINS`), then `<data dir>/local.ini`
/// (what `/_node/_local/_config` saved); whether `--admin-party` was given; and the `[ssl]`
/// settings, the command line's over the ini files'.
fn parse_args(
    mut args: impl Iterator<Item = String>,
    env_admins: Option<String>,
) -> Result<(Config, SocketAddr, bool, tls::Settings), String> {
    let mut config = Config {
        data_dir: Some(PathBuf::from("data")),
        ..Config::default()
    };
    let mut bind: Option<SocketAddr> = None;
    let (mut host, mut port) = ("127.0.0.1".to_string(), 5984u16);
    let (mut admin_party, mut log) = (false, false);
    let (mut ssl_cert, mut ssl_key, mut ssl_port, mut ssl_redirect) = (None, None, None, false);
    if let Some(list) = env_admins {
        for a in list.split(',').filter(|a| !a.is_empty()) {
            config.admins.push(parse_admin(a)?);
        }
    }
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{a} needs a value\n{USAGE}"));
        match a.as_str() {
            "--config" => {
                let f = value()?;
                let text = std::fs::read_to_string(&f).map_err(|e| format!("cannot read {f}: {e}"))?;
                let entries = parse_ini(&text).map_err(|e| format!("{f}: {e}"))?;
                apply_ini(&mut config, &mut host, &mut port, &entries)?;
                config.ini.extend(entries);
            }
            "--data" => config.data_dir = Some(PathBuf::from(value()?)),
            "--bind" => bind = Some(value()?.parse().map_err(|e| format!("bad --bind: {e}"))?),
            "--admin" => config.admins.push(parse_admin(&value()?)?),
            "--log" => log = true,
            "--admin-party" => admin_party = true,
            "--ssl-cert" => ssl_cert = Some(PathBuf::from(value()?)),
            "--ssl-key" => ssl_key = Some(PathBuf::from(value()?)),
            "--ssl-port" => ssl_port = Some(value()?.parse::<u16>().map_err(|e| format!("bad --ssl-port: {e}"))?),
            "--ssl-redirect" => ssl_redirect = true,
            "-h" | "--help" => return Err(USAGE.into()),
            "-V" | "--version" => return Err(format!("fairdb {}", env!("CARGO_PKG_VERSION"))),
            _ => return Err(format!("unknown argument {a}\n{USAGE}")),
        }
    }
    // the settings saved at runtime, read last (as CouchDB's local.ini), but for where the data
    // is, and the command line's --log
    let local = config.data_dir.clone().unwrap_or_default().join("local.ini");
    if let Ok(text) = std::fs::read_to_string(&local) {
        let entries: Vec<_> = parse_ini(&text)
            .map_err(|e| format!("{}: {e}", local.display()))?
            .into_iter()
            .filter(|(s, k, _)| !(s == "couchdb" && k == "database_dir"))
            .collect();
        apply_ini(&mut config, &mut host, &mut port, &entries).map_err(|e| format!("{}: {e}", local.display()))?;
        config.ini.extend(entries);
    }
    if log {
        config.ini.push(("log".into(), "level".into(), "info".into()));
    }
    config.config_file = Some(local);
    let bind = match bind {
        Some(b) => b,
        None => format!("{host}:{port}")
            .parse()
            .or_else(|_| format!("[{host}]:{port}").parse())
            .map_err(|e| format!("bad bind address {host}:{port}: {e}"))?,
    };
    config.port = bind.port();
    config.bind_address = bind.ip().to_string();
    let mut ssl = tls::Settings::from_ini(&config.ini)?;
    if ssl_cert.is_some() || ssl_key.is_some() {
        ssl.enable = true;
        ssl.cert_file = ssl_cert.or(ssl.cert_file);
        ssl.key_file = ssl_key.or(ssl.key_file);
    }
    if let Some(p) = ssl_port {
        ssl.port = p;
    }
    ssl.redirect_http |= ssl_redirect;
    ssl.check()?;
    Ok((config, bind, admin_party, ssl))
}

/// The stack of the runtime's threads (requests run on them): revision trees and nested
/// documents are walked recursively, and a database may raise its `_revs_limit` far above
/// CouchDB's 1000. Only the pages used are committed.
const THREAD_STACK: usize = 64 << 20;

/// `fairdb restore BACKUP --data DIR`, or `--check` to only check the backup.
fn restore(args: &[String]) -> Result<String, String> {
    let usage = "usage: fairdb restore BACKUP (--data NEWDIR | --check)";
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (from, to) = match args[..] {
        [from, "--data", to] | ["--data", to, from] => (from, Some(std::path::Path::new(to))),
        [from, "--check"] | ["--check", from] => (from, None),
        _ => return Err(usage.into()),
    };
    fairdb_http::backup::restore_dir(std::path::Path::new(from), to)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "restore") {
        match restore(&args[1..]) {
            Ok(done) => println!("{done}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(THREAD_STACK)
        .build()
        .expect("a tokio runtime");
    rt.block_on(serve());
}

async fn serve() {
    let (config, bind, admin_party, ssl) =
        match parse_args(std::env::args().skip(1), std::env::var("FAIRDB_ADMINS").ok()) {
            Ok(x) => x,
            Err(msg) => {
                eprintln!("{msg}");
                std::process::exit(2);
            }
        };
    let logs = logs::config(
        &config.ini,
        &config.node_name,
        &config.data_dir.clone().unwrap_or_default(),
    );
    let log_seen = logs.as_ref().is_ok_and(|l| {
        matches!(l.writer, fairdb_log::Writer::Stderr | fairdb_log::Writer::Journald)
            && l.level <= fairdb_log::Level::Notice
    });
    if let Err(e) = logs.and_then(fairdb_log::configure) {
        eprintln!("fairdb: {e}");
        std::process::exit(2);
    }
    // without an admin every request is an admin's: only for this machine, unless asked for
    // (CouchDB 3 does not start without one at all)
    if config.admins.is_empty() && !bind.ip().is_loopback() && !admin_party {
        eprintln!(
            "fairdb: no server admin, and {bind} is reachable from other machines: give one \
             (--admin NAME:PASSWORD, FAIRDB_ADMINS, or [admins] in an ini file), or \
             --admin-party to let everyone in as an admin"
        );
        std::process::exit(2);
    }
    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("fairdb: cannot listen on {bind}: {e}");
            std::process::exit(1);
        }
    };
    // HTTPS on the same address, its own port
    let secure = if ssl.enable {
        let tls_config = match ssl.server_config() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("fairdb: {e}");
                std::process::exit(1);
            }
        };
        if !ssl.ignored.is_empty() {
            fairdb_log::warning!(
                "[ssl] {} ignored: TLS 1.2 and 1.3 are offered with their safe cipher suites",
                ssl.ignored.join(", ")
            );
        }
        let addr = SocketAddr::new(bind.ip(), ssl.port);
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => Some((l, tokio_rustls::TlsAcceptor::from(tls_config))),
            Err(e) => {
                eprintln!("fairdb: cannot listen on {addr}: {e}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let party = config.admins.is_empty();
    let header_timeout = std::time::Duration::from_secs(
        config
            .ini
            .iter()
            .rev()
            .find(|(s, k, _)| s == "chttpd" && k == "header_timeout")
            .and_then(|(_, _, v)| v.trim().parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(HEADER_TIMEOUT),
    );
    // connections at once ([chttpd] server_options {max, N}, max_connections_per_ip)
    let limits = match limits::Limits::from_ini(&config.ini, limits::open_files()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("fairdb: {e}");
            std::process::exit(2);
        }
    };
    let dir = config.data_dir.clone().unwrap_or_default();
    let couch = match Couch::new(config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("fairdb: cannot use {}: {e}", dir.display());
            std::process::exit(1);
        }
    };
    // the system databases, as a CouchDB single-node setup makes them
    for sys in ["_users", "_replicator"] {
        if couch.get_db(sys).is_err() {
            if let Err(e) = couch.create_db(sys) {
                eprintln!("fairdb: cannot create {sys}: {}", e.reason);
                std::process::exit(1);
            }
        }
    }
    fairdb_http::start_replications(&couch);
    fairdb_http::start_cluster_sync(&couch);
    fairdb_http::start_compaction(&couch);
    fairdb_http::start_auto_purge(&couch);
    fairdb_http::start_hooks(&couch);
    let bind = listener.local_addr().unwrap_or(bind);
    let https = match &secure {
        Some((l, _)) => format!(
            " and https://{}",
            l.local_addr().map(|a| a.to_string()).unwrap_or_default()
        ),
        None => String::new(),
    };
    let started = format!(
        "fairdb {} listening on http://{bind}{https} (data in {}{})",
        env!("CARGO_PKG_VERSION"),
        dir.display(),
        if party { ", admin party: no authentication" } else { "" }
    );
    // on stderr wherever the log goes: who started the server (FairBird) reads the address there
    if !log_seen {
        eprintln!("{started}");
    }
    fairdb_log::notice!("{started}");
    let redirect = match &secure {
        Some((l, _)) if ssl.redirect_http => l.local_addr().ok().map(|a| a.port()),
        _ => None,
    };
    // SIGINT (Ctrl-C), and SIGTERM (systemd, launchd, docker stop) where there are signals
    let shutdown = async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            match signal(SignalKind::terminate()) {
                Ok(mut term) => {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {}
                        _ = term.recv() => {}
                    }
                }
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    };
    let servers = Servers {
        plain: router(couch.clone()),
        secure: router(couch).layer(axum::Extension(fairdb_http::Https)),
        redirect,
    };
    run(listener, secure, servers, header_timeout, limits, shutdown).await;
    fairdb_log::notice!("fairdb stopped");
}

/// What the connections are served with: plain HTTP, HTTPS (whose requests carry
/// [`fairdb_http::Https`]), and the HTTPS port plain requests from other machines are sent to
/// when `[ssl] redirect_http` is on.
struct Servers {
    plain: axum::Router,
    secure: axum::Router,
    redirect: Option<u16>,
}

/// How long a client has to send a request's headers, and how long a connection may wait idle
/// for its next request (`[chttpd] header_timeout`, seconds): a slow or silent client does not
/// keep a connection open for ever.
const HEADER_TIMEOUT: u64 = 60;

/// Serves the connections until `shutdown`, then lets the requests under way finish (for at
/// most a minute).
async fn run(
    listener: tokio::net::TcpListener,
    secure: Option<(tokio::net::TcpListener, tokio_rustls::TlsAcceptor)>,
    servers: Servers,
    header_timeout: std::time::Duration,
    limits: limits::Limits,
    shutdown: impl std::future::Future<Output = ()>,
) {
    let gate = limits::Gate::new(limits);
    // tells every connection to finish its requests and close
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    use hyper_util::rt::{TokioExecutor, TokioTimer};
    let mut builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout);
    builder.http2().timer(TokioTimer::new());
    let builder = std::sync::Arc::new(builder);
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    let servers = std::sync::Arc::new(servers);
    tokio::pin!(shutdown);
    loop {
        // a free slot first: at the limit, new clients wait in the kernel's queue
        let slot = tokio::select! {
            s = gate.slot() => s,
            () = &mut shutdown => break,
        };
        let tls_accept = async {
            match &secure {
                Some((l, acceptor)) => (l.accept().await, Some(acceptor.clone())),
                None => std::future::pending().await,
            }
        };
        let (accepted, acceptor) = tokio::select! {
            r = listener.accept() => (r, None),
            r = tls_accept => r,
            () = &mut shutdown => break,
        };
        let (tcp, peer) = match accepted {
            Ok(x) => x,
            // out of file descriptors and the like: a pause, then on
            Err(_) => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
        };
        // an address that already has its most connections: closed
        let Some(admitted) = gate.admit(slot, peer.ip()) else {
            drop(tcp);
            continue;
        };
        // no Nagle delay: small request/response pairs (_revs_diff, _bulk_get) would wait ~40ms
        let _ = tcp.set_nodelay(true);
        let (builder, watcher, servers) = (builder.clone(), graceful.watcher(), servers.clone());
        let conn = Conn {
            peer,
            idle: header_timeout,
            stop: stop_rx.clone(),
            watcher,
        };
        tokio::spawn(async move {
            let _admitted = admitted;
            // a connection that sends nothing (hyper's timer starts at the first byte)
            let mut first = [0u8; 1];
            if !matches!(
                tokio::time::timeout(header_timeout, tcp.peek(&mut first)).await,
                Ok(Ok(1..))
            ) {
                return;
            }
            match acceptor {
                Some(acceptor) => {
                    // the handshake, in the time a request's headers have
                    let Ok(Ok(tls)) = tokio::time::timeout(header_timeout, acceptor.accept(tcp)).await else {
                        return;
                    };
                    serve_connection(tls, conn, servers.secure.clone(), &builder).await;
                }
                None => match servers.redirect {
                    Some(port) if !peer.ip().to_canonical().is_loopback() => {
                        serve_connection(tcp, conn, redirector(port, peer.ip()), &builder).await;
                    }
                    _ => serve_connection(tcp, conn, servers.plain.clone(), &builder).await,
                },
            }
        });
    }
    drop(listener);
    drop(secure);
    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(60), graceful.shutdown()).await;
}

/// What a connection is served with besides its stream: its peer, how long it may sit idle,
/// the server's stop signal, and the server's count of open connections.
struct Conn {
    peer: SocketAddr,
    idle: std::time::Duration,
    stop: tokio::sync::watch::Receiver<bool>,
    watcher: hyper_util::server::graceful::Watcher,
}

/// A connection's requests: how many have started, and how many are under way (until their
/// answer's body is sent or dropped).
#[derive(Clone, Default)]
struct Activity {
    started: std::sync::Arc<std::sync::atomic::AtomicU64>,
    under_way: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// A request under way, while it lives.
struct UnderWay(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// An answer's body, holding its request's [`UnderWay`] until it is sent or dropped.
struct Counted {
    inner: axum::body::Body,
    _under_way: UnderWay,
}

impl http_body::Body for Counted {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::pin::Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// The app of one connection: each request gets the peer's address
/// ([`fairdb_http::Peer`]) and is counted in the connection's [`Activity`].
#[derive(Clone)]
struct Tracked {
    app: axum::Router,
    peer: SocketAddr,
    activity: Activity,
}

impl tower::Service<axum::http::Request<hyper::body::Incoming>> for Tracked {
    type Response = axum::response::Response;
    type Error = std::convert::Infallible;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut std::task::Context<'_>) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, mut req: axum::http::Request<hyper::body::Incoming>) -> Self::Future {
        use std::sync::atomic::Ordering;
        use tower::ServiceExt;
        self.activity.started.fetch_add(1, Ordering::AcqRel);
        self.activity.under_way.fetch_add(1, Ordering::AcqRel);
        let under_way = UnderWay(self.activity.under_way.clone());
        req.extensions_mut().insert(fairdb_http::Peer(self.peer));
        let app = self.app.clone();
        Box::pin(async move {
            let resp = app.oneshot(req).await?;
            Ok(resp.map(|inner| {
                axum::body::Body::new(Counted {
                    inner,
                    _under_way: under_way,
                })
            }))
        })
    }
}

/// How long a connection asked to close (idle, or the server stopping) has to do so once
/// nothing is under way on it: an HTTP/2 client that does not answer the closing ping is
/// then dropped.
const CLOSE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Serves one connection with `app`, until it closes or the server shuts down. A connection
/// with no request under way and none started for `idle` (HTTP/2 ones too, which hyper keeps
/// open however long they are idle) is closed: gracefully, then dropped if it is still open
/// [`CLOSE_GRACE`] later with nothing under way.
async fn serve_connection<S>(
    io: S,
    c: Conn,
    app: axum::Router,
    builder: &hyper_util::server::conn::auto::Builder<hyper_util::rt::TokioExecutor>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use std::sync::atomic::Ordering;
    let Conn {
        peer,
        idle,
        mut stop,
        watcher,
    } = c;
    let activity = Activity::default();
    let app = Tracked {
        app,
        peer,
        activity: activity.clone(),
    };
    // raw `"` in request targets, as mochiweb takes them
    let io = hyper_util::rt::TokioIo::new(fairdb_http::LenientIo::new(io));
    let service = hyper_util::service::TowerToHyperService::new(app);
    let conn = builder.serve_connection_with_upgrades(io, service);
    tokio::pin!(conn);
    let mut seen = 0;
    let mut closing = false;
    if *stop.borrow() {
        conn.as_mut().graceful_shutdown();
        closing = true;
    }
    loop {
        let tick = if closing { CLOSE_GRACE } else { idle };
        tokio::select! {
            _ = conn.as_mut() => break,
            r = stop.changed(), if !closing => {
                if r.is_err() || *stop.borrow() {
                    conn.as_mut().graceful_shutdown();
                    closing = true;
                }
            }
            () = tokio::time::sleep(tick) => {
                let quiet = activity.under_way.load(Ordering::Acquire) == 0;
                if closing {
                    if quiet {
                        break;
                    }
                    continue;
                }
                let started = activity.started.load(Ordering::Acquire);
                if quiet && started == seen {
                    conn.as_mut().graceful_shutdown();
                    closing = true;
                }
                seen = started;
            }
        }
    }
    // the server's shutdown waits for this
    drop(watcher);
}

/// `[ssl] redirect_http`: every request to the https URL, 301 for GET and HEAD, 308 (the
/// method and body kept) for the others.
fn redirector(port: u16, peer: std::net::IpAddr) -> axum::Router {
    use axum::http::{header, Method, StatusCode};
    use axum::response::IntoResponse;
    axum::Router::new().fallback(move |req: axum::extract::Request| async move {
        let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok());
        let target = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
        let Some(to) = tls::redirect_to(peer, host, target, port) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let status = if matches!(*req.method(), Method::GET | Method::HEAD) {
            StatusCode::MOVED_PERMANENTLY
        } else {
            StatusCode::PERMANENT_REDIRECT
        };
        (status, [(header::LOCATION, to)]).into_response()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini() {
        let text =
            "; comment\n[admins]\nadm = -pbkdf2:sha256-k,s,10\n\n[chttpd]\nport = 6000\nbind_address = 0.0.0.0\n\
                    require_valid_user = true\n[couchdb]\nmax_document_size = 10\ndatabase_dir = /x\n\
                    [chttpd_auth]\niterations = 5\npublic_fields = name, nick\n[log]\nlevel = info\n[other]\na = b\n";
        let e = parse_ini(text).unwrap();
        let mut c = Config::default();
        let (mut h, mut p) = (String::new(), 0);
        apply_ini(&mut c, &mut h, &mut p, &e).unwrap();
        assert_eq!((h.as_str(), p), ("0.0.0.0", 6000));
        assert_eq!(c.admins, vec![("adm".to_string(), "-pbkdf2:sha256-k,s,10".to_string())]);
        assert!(c.require_valid_user);
        assert_eq!((c.max_document_size, c.iterations), (10, 5));
        assert_eq!(c.public_fields, ["name", "nick"]);
        assert_eq!(c.data_dir, Some(PathBuf::from("/x")));
        assert!(parse_ini("[bad").is_err());
        assert!(parse_ini("novalue").is_err());
        let bad = parse_ini("[chttpd]\nport = x").unwrap();
        assert!(apply_ini(&mut c, &mut h, &mut p, &bad).is_err());
        assert_eq!(parse_admin("a:b").unwrap(), ("a".to_string(), "b".to_string()));
    }

    fn args(a: &[&str]) -> std::vec::IntoIter<String> {
        a.iter().map(|s| s.to_string()).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn command_line() {
        let (c, b, _, _) = parse_args(args(&[]), None).unwrap();
        assert_eq!(
            (c.data_dir, b),
            (Some(PathBuf::from("data")), "127.0.0.1:5984".parse().unwrap())
        );
        let (c, b, _, _) = parse_args(
            args(&["--data", "/d", "--bind", "0.0.0.0:1", "--admin", "a:b", "--log"]),
            Some("x:y,,z:w".into()),
        )
        .unwrap();
        assert_eq!(c.data_dir, Some(PathBuf::from("/d")));
        assert_eq!(b, "0.0.0.0:1".parse().unwrap());
        assert_eq!(c.admins.len(), 3);
        assert_eq!(c.ini, [("log".to_string(), "level".to_string(), "info".to_string())]);
        let dir = std::env::temp_dir().join(format!("fairdb-ini-{}", std::process::id()));
        std::fs::write(
            &dir,
            "[chttpd]\nbind_address = ::1\nport = 7000\nauthentication_handlers = jwt, default\n",
        )
        .unwrap();
        let (c, b, _, _) = parse_args(args(&["--config", dir.to_str().unwrap()]), None).unwrap();
        assert_eq!(b, "[::1]:7000".parse().unwrap());
        // every setting is kept for the runtime configuration
        assert!(c
            .ini
            .contains(&("chttpd".into(), "authentication_handlers".into(), "jwt, default".into())));
        std::fs::write(&dir, "[chttpd]\nbind_address = no such host\n").unwrap();
        assert!(parse_args(args(&["--config", dir.to_str().unwrap()]), None).is_err());
        std::fs::write(&dir, "[x\n").unwrap();
        assert!(parse_args(args(&["--config", dir.to_str().unwrap()]), None).is_err());
        std::fs::remove_file(&dir).unwrap();
        for bad in [
            &["--help"][..],
            &["-V"],
            &["--nope"],
            &["--data"],
            &["--bind", "x"],
            &["--admin", "noseparator"],
            &["--config", "/no/such/file.ini"],
        ] {
            assert!(parse_args(args(bad), None).is_err(), "{bad:?}");
        }
        assert!(parse_args(args(&[]), Some(":bad".into())).is_err());
        assert!(parse_admin(":b").is_err());
    }
}
