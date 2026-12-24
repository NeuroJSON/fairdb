//! The server's log, after CouchDB's `couch_log`: `[log] level`, and `writer` (`stderr`,
//! `file`, `journald`, `syslog`), each entry a line as CouchDB writes it, or a JSON object
//! (`format = json`). Entries of the audit trail (who changed what; [`audit`]) go to the log,
//! and to a file of their own when there is one.
//!
//! There is one log for the process. Until [`configure`] is called (tests, tools), warnings
//! and worse go to stderr.

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug = 1,
    Info,
    Notice,
    Warning,
    Error,
    Critical,
    Alert,
    Emergency,
    None,
}

impl Level {
    /// CouchDB's names and numbers.
    pub fn parse(t: &str) -> Option<Level> {
        Some(match t.trim() {
            "debug" | "1" => Level::Debug,
            "info" | "2" => Level::Info,
            "notice" | "3" => Level::Notice,
            "warning" | "warn" | "4" => Level::Warning,
            "error" | "err" | "5" => Level::Error,
            "critical" | "crit" | "6" => Level::Critical,
            "alert" | "7" => Level::Alert,
            "emergency" | "emerg" | "8" => Level::Emergency,
            "none" | "9" => Level::None,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Notice => "notice",
            Level::Warning => "warning",
            Level::Error => "error",
            Level::Critical => "critical",
            Level::Alert => "alert",
            Level::Emergency => "emergency",
            Level::None => "none",
        }
    }

    /// syslog's severity.
    fn severity(self) -> u8 {
        8 - (self as u8).min(8)
    }
}

/// A value of an entry's field.
#[derive(Clone, Copy, Debug)]
pub enum Field<'a> {
    Str(&'a str),
    Num(u64),
    Bool(bool),
}

impl<'a> From<&'a str> for Field<'a> {
    fn from(s: &'a str) -> Self {
        Field::Str(s)
    }
}

impl<'a> From<&'a String> for Field<'a> {
    fn from(s: &'a String) -> Self {
        Field::Str(s)
    }
}

impl From<u64> for Field<'_> {
    fn from(n: u64) -> Self {
        Field::Num(n)
    }
}

impl From<bool> for Field<'_> {
    fn from(b: bool) -> Self {
        Field::Bool(b)
    }
}

/// An entry.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub level: Level,
    /// The request it is about (`X-Couch-Request-ID`).
    pub request: Option<&'a str>,
    /// What it says, on a line.
    pub message: &'a str,
    /// What it says, by name (in JSON).
    pub fields: &'a [(&'a str, Field<'a>)],
}

/// Where the log goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writer {
    Stderr,
    /// Stderr, for systemd's journal: its level prefix, no time.
    Journald,
    File(PathBuf),
    Syslog {
        /// `host:port`
        to: String,
        appid: String,
        facility: u8,
    },
}

/// The number of a syslog facility (`local2`, CouchDB's default, when it has no such name).
pub fn facility(name: &str) -> u8 {
    const NAMES: [&str; 12] = [
        "kern", "user", "mail", "daemon", "auth", "syslog", "lpr", "news", "uucp", "clock", "authpriv", "ftp",
    ];
    if let Some(n) = name
        .strip_prefix("local")
        .and_then(|n| n.parse::<u8>().ok())
        .filter(|n| *n < 8)
    {
        return 16 + n;
    }
    NAMES.iter().position(|n| *n == name).map_or(18, |i| i as u8)
}

/// The log's settings.
#[derive(Clone, Debug)]
pub struct Config {
    pub level: Level,
    pub writer: Writer,
    /// JSON objects instead of CouchDB's lines.
    pub json: bool,
    /// The most bytes of a message.
    pub max_message: usize,
    /// This node's name, in each entry.
    pub node: String,
    /// A file for the audit trail alone.
    pub audit: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            level: Level::Notice,
            writer: Writer::Stderr,
            json: false,
            max_message: 16000,
            node: "fairdb@localhost".into(),
            audit: None,
        }
    }
}

/// A file appended to, and opened again when it was moved away (logrotate).
struct LogFile {
    path: PathBuf,
    file: File,
    checked: Instant,
}

/// How often a file is looked for under its name.
const CHECK: Duration = Duration::from_secs(1);

/// Readable by the server's user only: it says who does what.
fn append(path: &Path) -> std::io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

impl LogFile {
    fn open(path: &Path) -> std::io::Result<LogFile> {
        Ok(LogFile {
            path: path.to_path_buf(),
            file: append(path)?,
            checked: Instant::now(),
        })
    }

    fn moved(&self) -> bool {
        let Ok(named) = std::fs::metadata(&self.path) else {
            return true;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.file
                .metadata()
                .is_ok_and(|m| (m.dev(), m.ino()) != (named.dev(), named.ino()))
        }
        #[cfg(not(unix))]
        {
            let _ = named;
            false
        }
    }

    fn write(&mut self, line: &str) -> std::io::Result<()> {
        if self.checked.elapsed() >= CHECK {
            if self.moved() {
                self.file = append(&self.path)?;
            }
            self.checked = Instant::now();
        }
        // (in one call: a line is whole, and other processes' stay apart)
        self.file.write_all(line.as_bytes())
    }
}

enum Out {
    Stderr,
    File(LogFile),
    Syslog(UdpSocket),
}

struct State {
    config: Config,
    out: Out,
    audit: Option<LogFile>,
    /// When a failure to write was last told.
    told: Option<Instant>,
}

/// The level, read without the lock. Warnings until the log is configured.
static LEVEL: AtomicU8 = AtomicU8::new(Level::Warning as u8);
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the log as the settings say; an error names the file or address that cannot be
/// used, and changes nothing.
pub fn configure(config: Config) -> Result<(), String> {
    let open = |p: &Path| LogFile::open(p).map_err(|e| format!("cannot write the log {}: {e}", p.display()));
    let out = match &config.writer {
        Writer::Stderr | Writer::Journald => Out::Stderr,
        Writer::File(p) => Out::File(open(p)?),
        Writer::Syslog { to, .. } => {
            let any = if to.starts_with('[') { "[::]:0" } else { "0.0.0.0:0" };
            let sock = UdpSocket::bind(any).and_then(|s| s.connect(to.as_str()).map(|_| s));
            Out::Syslog(sock.map_err(|e| format!("cannot log to {to}: {e}"))?)
        }
    };
    let audit = config.audit.as_deref().map(open).transpose()?;
    LEVEL.store(config.level as u8, Ordering::Relaxed);
    *state() = Some(State {
        config,
        out,
        audit,
        told: None,
    });
    Ok(())
}

/// Changes the level.
pub fn set_level(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
}

/// Whether entries of a level are written.
pub fn enabled(level: Level) -> bool {
    level as u8 >= LEVEL.load(Ordering::Relaxed)
}

/// Writes an entry, if its level is.
pub fn write(e: &Entry<'_>) {
    if enabled(e.level) {
        emit(e, true, false);
    }
}

/// Writes an entry of the audit trail: to its own file, whatever the level, and to the log.
pub fn audit(e: &Entry<'_>) {
    emit(e, enabled(e.level), true);
}

fn emit(e: &Entry<'_>, log: bool, audit: bool) {
    let mut g = state();
    let Some(st) = g.as_mut() else {
        if log {
            eprintln!("{}", line(e, &Config::default(), SystemTime::now(), &Writer::Stderr));
        }
        return;
    };
    let now = SystemTime::now();
    let mut failed = None;
    if log {
        let text = if st.config.json && st.config.writer != Writer::Journald {
            json(e, &st.config, now)
        } else {
            line(e, &st.config, now, &st.config.writer)
        };
        let done = match &mut st.out {
            Out::Stderr => {
                // (a closed stderr is no reason to stop)
                let _ = std::io::stderr().write_all(format!("{text}\n").as_bytes());
                Ok(())
            }
            Out::File(f) => f.write(&format!("{text}\n")),
            // (nobody listening is an error of a datagram before: no news)
            Out::Syslog(s) => {
                let _ = s.send(text.as_bytes());
                Ok(())
            }
        };
        failed = done.err();
    }
    if audit {
        if let Some(f) = &mut st.audit {
            failed = f.write(&format!("{}\n", json(e, &st.config, now))).err().or(failed);
        }
    }
    if let Some(err) = failed {
        // a full disk: the entry goes to stderr, and why, once a minute
        if st.told.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            st.told = Some(Instant::now());
            eprintln!("[error] cannot write the log: {err}");
        }
        eprintln!("{}", line(e, &st.config, now, &Writer::Stderr));
    }
}

/// `2026-01-31T12:34:56.789012Z`
fn timestamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, secs) = ((d.as_secs() / 86400) as i64, d.as_secs() % 86400);
    // the civil date of a day number (H. Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        d.subsec_micros()
    )
}

/// At most `max` bytes of a text.
fn cut(t: &str, max: usize) -> (&str, &'static str) {
    if t.len() <= max {
        return (t, "");
    }
    let mut n = max;
    while !t.is_char_boundary(n) {
        n -= 1;
    }
    (&t[..n], "...")
}

/// A text on one line: what a client sent cannot begin an entry of its own, or move the
/// cursor of who reads it.
fn plain(out: &mut String, t: &str) {
    for c in t.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
}

/// An entry as CouchDB writes it: `[level] time node <pid> request message`.
fn line(e: &Entry<'_>, c: &Config, now: SystemTime, w: &Writer) -> String {
    let mut out = String::with_capacity(e.message.len() + 96);
    let pid = std::process::id();
    let mut id = String::new();
    plain(&mut id, cut(e.request.unwrap_or("--------"), 64).0);
    let _ = match w {
        Writer::Journald => write!(out, "<{}>{} <{pid}> {id} ", e.level.severity(), c.node),
        Writer::Syslog { appid, facility, .. } => {
            let pri = facility * 8 + e.level.severity();
            let host = c.node.rsplit('@').next().unwrap_or("-");
            write!(out, "<{pri}>1 {} {host} {appid} {pid} {id} - ", timestamp(now))
        }
        _ => write!(out, "[{}] {} {} <{pid}> {id} ", e.level.name(), timestamp(now), c.node),
    };
    let (text, more) = cut(e.message, c.max_message);
    plain(&mut out, text);
    out.push_str(more);
    out
}

fn quoted(out: &mut String, t: &str) {
    out.push('"');
    for c in t.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // (all of them are below U+10000)
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// An entry as a JSON object: `time`, `level`, `node`, `pid`, `request_id`, `message`, and
/// its fields.
fn json(e: &Entry<'_>, c: &Config, now: SystemTime) -> String {
    let mut out = String::with_capacity(e.message.len() + 160);
    let _ = write!(
        out,
        "{{\"time\":\"{}\",\"level\":\"{}\",\"node\":",
        timestamp(now),
        e.level.name()
    );
    quoted(&mut out, &c.node);
    let _ = write!(out, ",\"pid\":{}", std::process::id());
    if let Some(id) = e.request {
        out.push_str(",\"request_id\":");
        quoted(&mut out, cut(id, 64).0);
    }
    out.push_str(",\"message\":");
    let (text, more) = cut(e.message, c.max_message);
    quoted(&mut out, &format!("{text}{more}"));
    for (k, v) in e.fields {
        out.push(',');
        quoted(&mut out, k);
        out.push(':');
        match v {
            Field::Str(t) => quoted(&mut out, cut(t, c.max_message).0),
            Field::Num(n) => {
                let _ = write!(out, "{n}");
            }
            Field::Bool(b) => {
                let _ = write!(out, "{b}");
            }
        }
    }
    out.push('}');
    out
}

/// Writes a message at a level: `log!(Level::Info, "{n} documents")`.
#[macro_export]
macro_rules! log {
    ($level:expr, $($arg:tt)+) => {{
        let level = $level;
        if $crate::enabled(level) {
            $crate::write(&$crate::Entry {
                level,
                request: None,
                message: &format!($($arg)+),
                fields: &[],
            });
        }
    }};
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Error, $($arg)+) };
}

#[macro_export]
macro_rules! warning {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Warning, $($arg)+) };
}

#[macro_export]
macro_rules! notice {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Notice, $($arg)+) };
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Info, $($arg)+) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry<'a>(message: &'a str, fields: &'a [(&'a str, Field<'a>)]) -> Entry<'a> {
        Entry {
            level: Level::Notice,
            request: Some("0123abcdef"),
            message,
            fields,
        }
    }

    #[test]
    fn levels() {
        for l in [
            "debug",
            "info",
            "notice",
            "warning",
            "error",
            "critical",
            "alert",
            "emergency",
            "none",
        ] {
            assert_eq!(Level::parse(l).unwrap().name(), l);
        }
        assert_eq!(Level::parse(" warn "), Some(Level::Warning));
        assert_eq!(Level::parse("4"), Some(Level::Warning));
        assert_eq!(Level::parse("loud"), None);
        assert!(Level::Debug < Level::Info && Level::Emergency < Level::None);
        // syslog's: emergency 0 ... debug 7
        assert_eq!(
            (
                Level::Emergency.severity(),
                Level::Error.severity(),
                Level::Debug.severity()
            ),
            (0, 3, 7)
        );
        assert_eq!(
            (
                facility("local2"),
                facility("daemon"),
                facility("?"),
                facility("local9")
            ),
            (18, 3, 18, 18)
        );
    }

    #[test]
    fn times() {
        let at = |s: u64, us: u32| timestamp(UNIX_EPOCH + Duration::new(s, us * 1000));
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000000Z");
        assert_eq!(at(951_782_400, 1), "2000-02-29T00:00:00.000001Z");
        assert_eq!(at(1_798_113_906, 123_456), "2026-12-24T12:05:06.123456Z");
        assert_eq!(at(4_107_542_399, 999_999), "2100-02-28T23:59:59.999999Z");
        assert_eq!(at(4_107_542_400, 0), "2100-03-01T00:00:00.000000Z");
    }

    #[test]
    fn entries_as_text() {
        let c = Config::default();
        let pid = std::process::id();
        let t = line(&entry("a b", &[]), &c, UNIX_EPOCH, &Writer::Stderr);
        assert_eq!(
            t,
            format!("[notice] 1970-01-01T00:00:00.000000Z fairdb@localhost <{pid}> 0123abcdef a b")
        );
        // nobody writes entries of their own, or to the reader's terminal
        let bad = entry("x\n[error] forged\u{1b}[2J", &[]);
        let t = line(&bad, &c, UNIX_EPOCH, &Writer::Stderr);
        assert!(!t.contains('\n') && t.ends_with("x\\n[error] forged\\u{1b}[2J"), "{t}");
        let t = line(&entry("a", &[]), &c, UNIX_EPOCH, &Writer::Journald);
        assert_eq!(t, format!("<5>fairdb@localhost <{pid}> 0123abcdef a"));
        let w = Writer::Syslog {
            to: String::new(),
            appid: "couchdb".into(),
            facility: 18,
        };
        let t = line(&entry("a", &[]), &c, UNIX_EPOCH, &w);
        assert_eq!(
            t,
            format!("<149>1 1970-01-01T00:00:00.000000Z localhost couchdb {pid} 0123abcdef - a")
        );
        let short = Config { max_message: 4, ..c };
        assert!(line(&entry("abcé", &[]), &short, UNIX_EPOCH, &Writer::Stderr).ends_with(" abc..."));
    }

    #[test]
    fn entries_as_json() {
        let nasty = "a\"b\\c\n\u{1}\u{85}é𝄞";
        let fields = [
            ("user", Field::from(nasty)),
            ("status", 401u64.into()),
            ("ok", false.into()),
        ];
        let t = json(&entry(nasty, &fields), &Config::default(), UNIX_EPOCH);
        assert!(!t.contains('\n'));
        let v: serde_json::Value = serde_json::from_str(&t).unwrap();
        assert_eq!((&v["message"], &v["user"]), (&nasty.into(), &nasty.into()));
        assert_eq!((&v["status"], &v["ok"]), (&401.into(), &false.into()));
        assert_eq!(v["request_id"], "0123abcdef");
        assert_eq!(v["level"], "notice");
    }

    /// The process's one log: in one test.
    #[test]
    fn files_and_the_audit_trail() {
        let dir = std::env::temp_dir().join(format!("fairdb-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (log, trail) = (dir.join("fairdb.log"), dir.join("audit.log"));
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        let lines = |p: &Path| read(p).lines().count();
        configure(Config {
            writer: Writer::File(log.clone()),
            audit: Some(trail.clone()),
            ..Default::default()
        })
        .unwrap();
        notice!("hello {}", 1);
        info!("not at this level");
        assert_eq!(lines(&log), 1);
        assert!(read(&log).ends_with(" hello 1\n"));
        set_level(Level::Error);
        audit(&entry("an audit", &[("event", "login".into())]));
        // its own file whatever the level
        assert_eq!((lines(&log), lines(&trail)), (1, 1));
        set_level(Level::Info);
        audit(&entry("an audit", &[]));
        info!("now it is");
        assert_eq!((lines(&log), lines(&trail)), (3, 2));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&trail).unwrap().permissions().mode() & 0o777, 0o600);
            // moved away by logrotate: a new one is begun
            std::fs::rename(&log, dir.join("fairdb.log.1")).unwrap();
            std::thread::sleep(CHECK + Duration::from_millis(50));
            info!("after");
            assert_eq!(lines(&log), 1);
            assert_eq!(lines(&dir.join("fairdb.log.1")), 3);
        }
        // what cannot be used is an error, and the log goes on as it was
        let bad = Config {
            writer: Writer::File(dir.join("no/such/dir.log")),
            ..Default::default()
        };
        assert!(configure(bad).unwrap_err().contains("dir.log"));
        info!("still here");
        assert!(read(&log).ends_with(" still here\n"));
        // syslog
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        configure(Config {
            writer: Writer::Syslog {
                to: server.local_addr().unwrap().to_string(),
                appid: "fairdb".into(),
                facility: facility("local2"),
            },
            ..Default::default()
        })
        .unwrap();
        warning!("over the network");
        let mut buf = [0; 1000];
        let n = server.recv(&mut buf).unwrap();
        let t = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(t.starts_with("<148>1 ") && t.ends_with(" - over the network"), "{t}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
