//! `[log]`, CouchDB's settings of the log and FairDB's own two:
//!
//! - `level` (`notice`; from `info` on, requests are logged): the only one that can be changed
//!   while the server runs.
//! - `writer`: `stderr`, `file` (`file`, a path), `journald`, or `syslog` (`syslog_host`,
//!   `syslog_port`, `syslog_appid`, `syslog_facility`).
//! - `max_message_size` (16000).
//! - `format`: `text`, CouchDB's lines, or `json`.
//! - `audit_file`: the audit trail, in a file of its own too.
//!
//! Paths are taken from the data directory.

use std::path::Path;

use fairdb_log::{facility, Config, Level, Writer};

pub fn config(ini: &[(String, String, String)], node: &str, data: &Path) -> Result<Config, String> {
    let get = |key: &str| {
        let last = ini.iter().rev().find(|(s, k, _)| s == "log" && k == key);
        last.map(|(_, _, v)| v.trim()).filter(|v| !v.is_empty())
    };
    let bad = |k: &str, v: &str, one: &str| format!("[log] {k} = {v}: expected {one}");
    let mut c = Config {
        node: node.to_string(),
        audit: get("audit_file").map(|p| data.join(p)),
        ..Config::default()
    };
    if let Some(l) = get("level") {
        c.level = Level::parse(l).ok_or_else(|| bad("level", l, "debug, info, notice, warning, error... or none"))?;
    }
    if let Some(n) = get("max_message_size") {
        c.max_message = n.parse().map_err(|_| bad("max_message_size", n, "a number"))?;
    }
    c.json = match get("format") {
        None | Some("text") => false,
        Some("json") => true,
        Some(f) => return Err(bad("format", f, "text or json")),
    };
    c.writer = match get("writer") {
        None | Some("stderr") => Writer::Stderr,
        Some("journald") => Writer::Journald,
        Some("file") => Writer::File(data.join(get("file").unwrap_or("fairdb.log"))),
        Some("syslog") => {
            let host = get("syslog_host").ok_or("[log] writer = syslog needs syslog_host")?;
            let port = get("syslog_port").unwrap_or("514");
            let port: u16 = port.parse().map_err(|_| bad("syslog_port", port, "a port"))?;
            // (an IPv6 address)
            let host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.to_string()
            };
            Writer::Syslog {
                to: format!("{host}:{port}"),
                appid: get("syslog_appid").unwrap_or("fairdb").to_string(),
                facility: facility(get("syslog_facility").unwrap_or("local2")),
            }
        }
        Some(w) => return Err(bad("writer", w, "stderr, file, journald or syslog")),
    };
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(lines: &[(&str, &str)]) -> Result<Config, String> {
        let ini: Vec<_> = lines
            .iter()
            .map(|(k, v)| ("log".to_string(), k.to_string(), v.to_string()))
            .collect();
        config(&ini, "n1", Path::new("/data"))
    }

    #[test]
    fn settings() {
        let c = of(&[]).unwrap();
        assert_eq!(
            (c.level, c.writer, c.json, c.audit),
            (Level::Notice, Writer::Stderr, false, None)
        );
        let c = of(&[
            ("level", "info"),
            ("level", "warn"),
            ("writer", "file"),
            ("format", "json"),
            ("audit_file", "/var/log/audit.log"),
        ])
        .unwrap();
        assert_eq!((c.level, c.json), (Level::Warning, true));
        assert_eq!(c.writer, Writer::File(Path::new("/data").join("fairdb.log")));
        assert_eq!(c.audit, Some("/var/log/audit.log".into()));
        let c = of(&[
            ("writer", "syslog"),
            ("syslog_host", "::1"),
            ("syslog_facility", "daemon"),
        ])
        .unwrap();
        assert_eq!(
            c.writer,
            Writer::Syslog {
                to: "[::1]:514".into(),
                appid: "fairdb".into(),
                facility: 3
            }
        );
        for bad in [
            ("level", "loud"),
            ("writer", "printer"),
            ("format", "xml"),
            ("writer", "syslog"),
            ("max_message_size", "x"),
        ] {
            assert!(of(&[bad]).unwrap_err().contains("[log]"), "{bad:?}");
        }
    }
}
