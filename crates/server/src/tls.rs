//! HTTPS: CouchDB's `[ssl]` section, served with rustls (no system OpenSSL is needed).
//!
//! ```ini
//! [ssl]
//! enable = true
//! port = 6984
//! cert_file = /etc/fairdb/cert.pem      ; the chain, the server's certificate first
//! key_file = /etc/fairdb/key.pem        ; PKCS#8, PKCS#1 (RSA) or SEC1 (EC), unencrypted
//! ; client certificates
//! cacert_file = /etc/fairdb/ca.pem
//! verify_ssl_certificates = true        ; a certificate offered must verify
//! fail_if_no_peer_cert = true           ; and one must be offered
//! tls_versions = ['tlsv1.2', 'tlsv1.3']
//! ; FairDB's own
//! redirect_http = true                  ; plain HTTP from other machines → https
//! reload_interval = 30                  ; seconds between looks at the files
//! ```
//!
//! The certificate and key are read again when their files change (a renewal by certbot, for
//! instance), at most once per `reload_interval`, without a restart; a pair that cannot be
//! read is reported and the one before kept. CouchDB's OpenSSL settings that rustls has no
//! use for (`ciphers`, `signature_algs`, `ecc_curves`, `secure_renegotiate`,
//! `ssl_certificate_max_depth`, `verify_fun`) are noted at start and ignored: rustls offers
//! only TLS 1.2 and 1.3 with safe cipher suites, and never renegotiates.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use tokio_rustls::rustls::crypto::{ring, CryptoProvider};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert, WebPkiClientVerifier};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{version, RootCertStore, ServerConfig, SupportedProtocolVersion};

/// `[ssl] port`'s default, as CouchDB's.
pub const PORT: u16 = 6984;

/// `[ssl] reload_interval`'s default, seconds.
const RELOAD: u64 = 30;

/// The `[ssl]` settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enable: bool,
    pub port: u16,
    pub cert_file: Option<PathBuf>,
    pub key_file: Option<PathBuf>,
    pub cacert_file: Option<PathBuf>,
    /// `verify_ssl_certificates`: a client certificate offered must verify.
    pub verify_peer: bool,
    /// `fail_if_no_peer_cert`: and one must be offered.
    pub require_peer: bool,
    /// TLS 1.2, TLS 1.3, or both.
    pub tls12: bool,
    pub tls13: bool,
    /// Plain HTTP from other machines is sent to the https URL.
    pub redirect_http: bool,
    pub reload_interval: Duration,
    /// The settings given that are ignored, for a note at start.
    pub ignored: Vec<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enable: false,
            port: PORT,
            cert_file: None,
            key_file: None,
            cacert_file: None,
            verify_peer: false,
            require_peer: false,
            tls12: true,
            tls13: true,
            redirect_http: false,
            reload_interval: Duration::from_secs(RELOAD),
            ignored: Vec::new(),
        }
    }
}

fn boolean(key: &str, v: &str) -> Result<bool, String> {
    match v.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("[ssl] {key} must be true or false, not {v:?}")),
    }
}

/// `tls_versions`, an Erlang list as CouchDB takes it: `[tlsv1.2, 'tlsv1.3']`.
fn versions(v: &str) -> Result<(bool, bool), String> {
    let v = v.trim();
    if v.is_empty() || v == "undefined" {
        return Ok((true, true));
    }
    let (mut t12, mut t13) = (false, false);
    for name in v
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches(|c| c == '\'' || c == '"'))
        .filter(|s| !s.is_empty())
    {
        match name {
            "tlsv1.2" => t12 = true,
            "tlsv1.3" => t13 = true,
            "tlsv1" | "tlsv1.1" | "sslv3" => {
                return Err(format!(
                    "[ssl] tls_versions: {name} is not offered (it is obsolete); give tlsv1.2 and/or tlsv1.3"
                ))
            }
            _ => return Err(format!("[ssl] tls_versions: unknown version {name:?}")),
        }
    }
    if !(t12 || t13) {
        return Err("[ssl] tls_versions names no version".into());
    }
    Ok((t12, t13))
}

impl Settings {
    /// From the ini entries in the order read (the last of a key wins).
    pub fn from_ini(entries: &[(String, String, String)]) -> Result<Settings, String> {
        let mut s = Settings::default();
        for (_, k, v) in entries.iter().filter(|(sec, _, _)| sec == "ssl") {
            let path = || (!v.trim().is_empty()).then(|| PathBuf::from(v.trim()));
            match k.as_str() {
                "enable" => s.enable = boolean(k, v)?,
                "port" => s.port = v.trim().parse().map_err(|_| format!("[ssl] port: bad port {v:?}"))?,
                "cert_file" => s.cert_file = path(),
                "key_file" => s.key_file = path(),
                "cacert_file" => s.cacert_file = path(),
                "verify_ssl_certificates" => s.verify_peer = boolean(k, v)?,
                "fail_if_no_peer_cert" => s.require_peer = boolean(k, v)?,
                "tls_versions" => (s.tls12, s.tls13) = versions(v)?,
                "redirect_http" => s.redirect_http = boolean(k, v)?,
                "reload_interval" => {
                    s.reload_interval = Duration::from_secs(
                        v.trim()
                            .parse()
                            .map_err(|_| format!("[ssl] reload_interval: bad number of seconds {v:?}"))?,
                    )
                }
                "password" if !v.trim().is_empty() => {
                    return Err("[ssl] password: encrypted keys are not read; decrypt the key \
                                (openssl pkey -in key.pem -out plain.pem) and give that"
                        .into())
                }
                "ciphers"
                | "signature_algs"
                | "ecc_curves"
                | "secure_renegotiate"
                | "ssl_certificate_max_depth"
                | "verify_fun" => {
                    if !s.ignored.contains(k) {
                        s.ignored.push(k.clone());
                    }
                }
                _ => {}
            }
        }
        Ok(s)
    }

    /// What is wrong with the settings, before any file is read.
    pub fn check(&self) -> Result<(), String> {
        if !self.enable {
            return Ok(());
        }
        if self.cert_file.is_none() || self.key_file.is_none() {
            return Err(
                "SSL enabled but PEM certificates are missing: give [ssl] cert_file and \
                        key_file (or --ssl-cert and --ssl-key)"
                    .into(),
            );
        }
        if (self.verify_peer || self.require_peer) && self.cacert_file.is_none() {
            return Err(
                "[ssl] verify_ssl_certificates needs cacert_file, the CA certificates that \
                        client certificates are checked against"
                    .into(),
            );
        }
        Ok(())
    }

    /// The server's TLS configuration, the certificate and key read (and read again as they
    /// change).
    pub fn server_config(&self) -> Result<Arc<ServerConfig>, String> {
        self.check()?;
        let (cert, key) = (
            self.cert_file.clone().unwrap_or_default(),
            self.key_file.clone().unwrap_or_default(),
        );
        let provider = Arc::new(provider());
        let mut vs: Vec<&'static SupportedProtocolVersion> = Vec::new();
        if self.tls13 {
            vs.push(&version::TLS13);
        }
        if self.tls12 {
            vs.push(&version::TLS12);
        }
        let builder = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&vs)
            .map_err(|e| format!("TLS: {e}"))?;
        let builder = match &self.cacert_file {
            Some(ca) if self.verify_peer || self.require_peer => {
                let mut roots = RootCertStore::empty();
                for c in certs(ca)? {
                    roots
                        .add(c)
                        .map_err(|e| format!("{}: not a CA certificate: {e}", ca.display()))?;
                }
                let mut v = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone());
                if !self.require_peer {
                    v = v.allow_unauthenticated();
                }
                builder.with_client_cert_verifier(v.build().map_err(|e| format!("{}: {e}", ca.display()))?)
            }
            _ => builder.with_no_client_auth(),
        };
        let resolver = Reloading::new(cert, key, provider, self.reload_interval)?;
        let mut config = builder.with_cert_resolver(Arc::new(resolver));
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }
}

/// rustls's ring provider. rustls marks it deprecated only because it has no post-quantum
/// key exchange (aws-lc-rs has, but needs a C toolchain with cmake to build); the replicator's
/// client uses ring too, and TLS 1.3 with X25519 is what CouchDB's OpenSSL offers.
#[allow(deprecated)]
fn provider() -> CryptoProvider {
    ring::default_provider()
}

/// The certificates of a PEM file.
fn certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let text = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let out = CertificateDer::pem_slice_iter(&text)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if out.is_empty() {
        return Err(format!("{}: no CERTIFICATE in it", path.display()));
    }
    Ok(out)
}

/// The chain and key, checked to belong together.
fn load(cert: &Path, key: &Path, provider: &CryptoProvider) -> Result<Arc<CertifiedKey>, String> {
    let chain = certs(cert)?;
    let text = std::fs::read(key).map_err(|e| format!("cannot read {}: {e}", key.display()))?;
    if text.windows(9).any(|w| w == b"ENCRYPTED") {
        return Err(format!(
            "{}: the key is encrypted; decrypt it (openssl pkey -in key.pem -out plain.pem) and give that",
            key.display()
        ));
    }
    let der = PrivateKeyDer::from_pem_slice(&text).map_err(|e| format!("{}: no private key: {e}", key.display()))?;
    CertifiedKey::from_der(chain, der, provider)
        .map(Arc::new)
        .map_err(|e| format!("{} and {}: {e}", cert.display(), key.display()))
}

/// When a file was last changed, and its size.
fn stamp(p: &Path) -> Option<(SystemTime, u64)> {
    std::fs::metadata(p)
        .ok()
        .map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()))
}

/// The certificate in use, read again when its files change.
#[derive(Debug)]
struct Reloading {
    cert: PathBuf,
    key: PathBuf,
    provider: Arc<CryptoProvider>,
    every: Duration,
    state: RwLock<State>,
}

#[derive(Debug)]
struct State {
    current: Arc<CertifiedKey>,
    stamps: [Option<(SystemTime, u64)>; 2],
    checked: Instant,
    /// The last failure reported (not reported again until the files change).
    failed: Option<[Option<(SystemTime, u64)>; 2]>,
}

impl Reloading {
    fn new(cert: PathBuf, key: PathBuf, provider: Arc<CryptoProvider>, every: Duration) -> Result<Reloading, String> {
        let stamps = [stamp(&cert), stamp(&key)];
        let current = load(&cert, &key, &provider)?;
        Ok(Reloading {
            cert,
            key,
            provider,
            every,
            state: RwLock::new(State {
                current,
                stamps,
                checked: Instant::now(),
                failed: None,
            }),
        })
    }

    /// Reads the files again if it is time to look and they changed.
    fn refresh(&self) {
        {
            let s = self.state.read().unwrap_or_else(|e| e.into_inner());
            if s.checked.elapsed() < self.every {
                return;
            }
        }
        let mut s = self.state.write().unwrap_or_else(|e| e.into_inner());
        if s.checked.elapsed() < self.every {
            return;
        }
        s.checked = Instant::now();
        let now = [stamp(&self.cert), stamp(&self.key)];
        if now == s.stamps || s.failed == Some(now) {
            return;
        }
        match load(&self.cert, &self.key, &self.provider) {
            Ok(k) => {
                s.current = k;
                s.stamps = now;
                s.failed = None;
                eprintln!("fairdb: TLS certificate read again from {}", self.cert.display());
            }
            Err(e) => {
                s.failed = Some(now);
                eprintln!("fairdb: TLS certificate not changed: {e}");
            }
        }
    }
}

impl ResolvesServerCert for Reloading {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.refresh();
        Some(self.state.read().unwrap_or_else(|e| e.into_inner()).current.clone())
    }
}

/// Where a plain-HTTP request is sent when `redirect_http` is on: `None` to serve it (from
/// this machine, so local tools keep working over HTTP), else the `Location`.
pub fn redirect_to(peer: std::net::IpAddr, host: Option<&str>, path_and_query: &str, port: u16) -> Option<String> {
    if peer.to_canonical().is_loopback() {
        return None;
    }
    let host = host.unwrap_or("localhost");
    // the host without its port; `[v6]` kept whole
    let name = match host.rfind(':') {
        Some(i) if !host[i..].contains(']') => &host[..i],
        _ => host,
    };
    let port = if port == 443 { String::new() } else { format!(":{port}") };
    Some(format!("https://{name}{port}{path_and_query}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ini(text: &str) -> Vec<(String, String, String)> {
        text.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| ("ssl".to_string(), k.trim().to_string(), v.trim().to_string()))
            .collect()
    }

    #[test]
    fn settings() {
        assert_eq!(Settings::from_ini(&[]).unwrap(), Settings::default());
        let s = Settings::from_ini(&ini(
            "enable = true\nport = 7000\ncert_file = /c\nkey_file = /k\ntls_versions = ['tlsv1.3']\n\
             ciphers = x\nciphers = y\nredirect_http = true\nreload_interval = 5\nport = 7001",
        ))
        .unwrap();
        assert!(s.enable && s.redirect_http && s.tls13 && !s.tls12);
        assert_eq!(s.port, 7001);
        assert_eq!(s.cert_file, Some(PathBuf::from("/c")));
        assert_eq!(s.ignored, ["ciphers"]);
        assert_eq!(s.reload_interval, Duration::from_secs(5));
        assert!(s.check().is_ok());
        assert_eq!(versions("[tlsv1.2, \"tlsv1.3\"]").unwrap(), (true, true));
        assert_eq!(versions("undefined").unwrap(), (true, true));
        for bad in [
            "enable = yes",
            "port = 99999",
            "tls_versions = [tlsv1]",
            "tls_versions = ['tlsv1.1', 'tlsv1.2']",
            "tls_versions = [tls9]",
            "tls_versions = []",
            "password = secret",
            "reload_interval = soon",
        ] {
            assert!(Settings::from_ini(&ini(bad)).is_err(), "{bad}");
        }
        // an empty password is no password
        assert!(Settings::from_ini(&ini("password =")).is_ok());
        let no_files = Settings::from_ini(&ini("enable = true")).unwrap();
        assert!(no_files.check().unwrap_err().contains("PEM certificates are missing"));
        let no_ca = Settings::from_ini(&ini(
            "enable = true\ncert_file = c\nkey_file = k\nverify_ssl_certificates = true",
        ))
        .unwrap();
        assert!(no_ca.check().unwrap_err().contains("cacert_file"));
        // not enabled: nothing to check
        assert!(Settings::from_ini(&ini("cert_file = c")).unwrap().check().is_ok());
    }

    #[test]
    fn redirects() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        assert_eq!(redirect_to(ip("127.0.0.1"), Some("h"), "/", 6984), None);
        assert_eq!(redirect_to(ip("::1"), Some("h"), "/", 6984), None);
        assert_eq!(redirect_to(ip("::ffff:127.0.0.1"), Some("h"), "/", 6984), None);
        assert_eq!(
            redirect_to(ip("10.0.0.2"), Some("db.org:5984"), "/a?b=1", 6984).as_deref(),
            Some("https://db.org:6984/a?b=1")
        );
        assert_eq!(
            redirect_to(ip("10.0.0.2"), Some("db.org"), "/", 443).as_deref(),
            Some("https://db.org/")
        );
        assert_eq!(
            redirect_to(ip("10.0.0.2"), Some("[2001:db8::1]:5984"), "/", 6984).as_deref(),
            Some("https://[2001:db8::1]:6984/")
        );
        assert_eq!(
            redirect_to(ip("10.0.0.2"), Some("[2001:db8::1]"), "/", 6984).as_deref(),
            Some("https://[2001:db8::1]:6984/")
        );
        assert_eq!(
            redirect_to(ip("10.0.0.2"), None, "/", 6984).as_deref(),
            Some("https://localhost:6984/")
        );
    }

    #[test]
    fn keys() {
        let dir = std::env::temp_dir().join(format!("fairdb-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let provider = provider();
        for alg in [&rcgen::PKCS_ECDSA_P256_SHA256, &rcgen::PKCS_ED25519] {
            let key = rcgen::KeyPair::generate_for(alg).unwrap();
            let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
                .unwrap()
                .self_signed(&key)
                .unwrap();
            let (c, k) = (dir.join("c.pem"), dir.join("k.pem"));
            std::fs::write(&c, cert.pem()).unwrap();
            std::fs::write(&k, key.serialize_pem()).unwrap();
            assert!(load(&c, &k, &provider).is_ok(), "{alg:?}");
            // a key of another certificate
            let other = rcgen::KeyPair::generate_for(alg).unwrap();
            std::fs::write(&k, other.serialize_pem()).unwrap();
            assert!(load(&c, &k, &provider).is_err(), "{alg:?}");
        }
        // PKCS#1 (RSA) and SEC1 (EC) keys, as openssl writes them
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tls");
        for (c, k) in [
            ("rsa-cert.pem", "rsa-pkcs1-key.pem"),
            ("ec-cert.pem", "ec-sec1-key.pem"),
        ] {
            assert!(load(&fixtures.join(c), &fixtures.join(k), &provider).is_ok(), "{k}");
        }
        assert!(load(
            &fixtures.join("rsa-cert.pem"),
            &fixtures.join("ec-sec1-key.pem"),
            &provider
        )
        .is_err());
        let (c, k) = (dir.join("c.pem"), dir.join("k.pem"));
        std::fs::write(
            &k,
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
        )
        .unwrap();
        assert!(load(&c, &k, &provider).unwrap_err().contains("encrypted"));
        std::fs::write(&c, "nothing").unwrap();
        assert!(load(&c, &k, &provider).unwrap_err().contains("no CERTIFICATE"));
        assert!(load(&dir.join("none"), &k, &provider)
            .unwrap_err()
            .contains("cannot read"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
