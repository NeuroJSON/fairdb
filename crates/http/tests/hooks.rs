//! Change hooks: a design document's `hooks` POST matching changes to a URL.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// A receiver: what it was sent, and whether it answers 500.
struct Receiver {
    port: u16,
    got: Arc<Mutex<Vec<Value>>>,
    failing: Arc<AtomicBool>,
}

fn receiver() -> Receiver {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let got = Arc::new(Mutex::new(Vec::new()));
    let failing = Arc::new(AtomicBool::new(false));
    let (g, f) = (got.clone(), failing.clone());
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; len];
            let _ = r.read_exact(&mut body);
            let status = if f.load(Ordering::SeqCst) {
                "500 Internal Server Error"
            } else {
                g.lock()
                    .unwrap()
                    .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                "200 OK"
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    Receiver { port, got, failing }
}

/// Waits for the receiver to have `n` deliveries.
async fn wait_for(rx: &Receiver, n: usize, secs: u64) -> Vec<Value> {
    let t0 = Instant::now();
    loop {
        let got = rx.got.lock().unwrap().clone();
        if got.len() >= n || t0.elapsed() > Duration::from_secs(secs) {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_deliver_matching_changes() {
    let rx = receiver();
    let app = server(&[("allowed_hosts", "127.0.0.1")]);
    call(&app, "PUT", "/db", None).await;
    call(&app, "PUT", "/db/a", Some(json!({"status": "draft", "name": "A"}))).await;
    call(&app, "PUT", "/db/b", Some(json!({"status": "released", "name": "B"}))).await;
    let (s, _) = call(
        &app,
        "PUT",
        "/db/_design/h",
        Some(json!({"hooks": {"released": {
            "url": format!("http://127.0.0.1:{}/hook", rx.port),
            "selector": {"status": "released"},
            "transform": "function (doc) { return {name: doc.name}; }",
            "since": 0
        }}})),
    )
    .await;
    assert_eq!(s, 201);
    // the change from before the hook was made, since it starts at 0
    let got = wait_for(&rx, 1, 5).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["db"], "db");
    assert_eq!(got[0]["hook"], "_design/h/released");
    assert_eq!(got[0]["results"][0]["id"], "b");
    assert_eq!(got[0]["results"][0]["value"], json!({"name": "B"}));
    // a draft released later
    let (_, a) = call(&app, "GET", "/db/a", None).await;
    let mut a2 = a.clone();
    a2["status"] = json!("released");
    call(&app, "PUT", "/db/a", Some(a2)).await;
    let got = wait_for(&rx, 2, 5).await;
    assert_eq!(got.len(), 2);
    assert_eq!(got[1]["results"][0]["id"], "a");
    // deletions are not sent unless asked
    let (_, b) = call(&app, "GET", "/db/b", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/b?rev={}", b["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    // the receiver fails: the change waits, the error shows, then it goes through
    rx.failing.store(true, Ordering::SeqCst);
    call(&app, "PUT", "/db/c", Some(json!({"status": "released", "name": "C"}))).await;
    let t0 = Instant::now();
    loop {
        let (_, v) = call(&app, "GET", "/db/_hooks", None).await;
        if v["hooks"][0]["failures"].as_u64().unwrap_or(0) > 0 {
            assert!(v["hooks"][0]["last_error"].as_str().unwrap().contains("500"));
            assert_eq!(v["hooks"][0]["state"], "retrying");
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    rx.failing.store(false, Ordering::SeqCst);
    let got = wait_for(&rx, 3, 10).await;
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[2]["results"][0]["id"], "c");
    // the count goes up once the receiver's answer is back, a moment after it has the change
    let t0 = Instant::now();
    let v = loop {
        let (_, v) = call(&app, "GET", "/db/_hooks", None).await;
        if v["hooks"][0]["delivered"] == 3 || t0.elapsed() > Duration::from_secs(5) {
            break v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(v["hooks"][0]["delivered"], 3, "{v}");
    assert_eq!(v["hooks"][0]["pending_changes"], 0);
    assert_eq!(v["hooks"][0]["state"], "running");
    // an unusable hook is listed as such
    call(
        &app,
        "PUT",
        "/db/_design/bad",
        Some(json!({"hooks": {"x": {"url": "ftp://nowhere"}}})),
    )
    .await;
    let (_, v) = call(&app, "GET", "/db/_hooks", None).await;
    assert!(v["hooks"].as_array().unwrap().iter().any(|x| x["state"] == "invalid"));
}

/// A receiver that keeps each delivery's headers (lowercased) and body.
fn recording_receiver() -> (u16, Arc<Mutex<Vec<(Vec<(String, String)>, Value)>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let (mut len, mut headers) = (0usize, Vec::new());
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                    if k == "content-length" {
                        len = v.parse().unwrap_or(0);
                    }
                    headers.push((k, v));
                }
            }
            let mut body = vec![0; len];
            let _ = r.read_exact(&mut body);
            g.lock()
                .unwrap()
                .push((headers, serde_json::from_slice(&body).unwrap_or(Value::Null)));
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    (port, got)
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_options_secrets_and_resets() {
    let (port, got) = recording_receiver();
    let app = server(&[("allowed_hosts", "127.0.0.1")]);
    call(&app, "PUT", "/db", None).await;
    let (s, _) = call(
        &app,
        "PUT",
        "/_node/_local/_config/hooks/secret.k",
        Some(json!("s3cret")),
    )
    .await;
    assert_eq!(s, 200);
    for i in 0..5 {
        call(&app, "PUT", &format!("/db/d{i}"), Some(json!({"n": i}))).await;
    }
    let url = format!("http://127.0.0.1:{port}/in");
    let (s, v) = call(
        &app,
        "PUT",
        "/db/_design/h",
        Some(json!({"hooks": {
            "all": {"url": url, "since": 0, "include_docs": true, "deleted": true, "batch_size": 2,
                    "headers": {"X-Source": "test", "X-Bad": 3}, "secret": "k"},
            "odd": {"url": url, "since": 0,
                    "transform": "function (doc) { if (doc.n % 2 == 0) return null; if (doc.n == 3) throw 'no'; return doc.n; }"},
            "nosecret": {"url": url, "since": 0, "secret": "missing"},
            "notobject": 3,
            "nourl": {"selector": {}},
            "badsel": {"url": url, "selector": {"$nonesuch": 1}}
        }})),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let deliveries = |hook: &str| -> Vec<(Vec<(String, String)>, Value)> {
        got.lock()
            .unwrap()
            .iter()
            .filter(|(_, b)| b["hook"] == hook)
            .cloned()
            .collect()
    };
    let t0 = Instant::now();
    while deliveries("_design/h/all").len() < 3 || deliveries("_design/h/odd").is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", got.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // batches of 2, documents included, headers and the signature
    let all = deliveries("_design/h/all");
    let rows: Vec<&Value> = all.iter().flat_map(|(_, b)| b["results"].as_array().unwrap()).collect();
    assert_eq!(rows.len(), 5);
    assert!(all.iter().all(|(_, b)| b["results"].as_array().unwrap().len() <= 2));
    assert_eq!(rows[0]["doc"]["n"], 0);
    let (headers, body) = &all[0];
    let h = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    assert_eq!(h("x-source").as_deref(), Some("test"));
    assert_eq!(h("x-bad"), None);
    let sig = h("x-fairdb-signature").unwrap();
    assert!(sig.starts_with("sha256=") && sig.len() == 7 + 64, "{sig}");
    assert!(body["last_seq"].is_string());
    // the transform: null and a throw leave changes out
    let odd: Vec<Value> = deliveries("_design/h/odd")
        .iter()
        .flat_map(|(_, b)| b["results"].as_array().unwrap().clone())
        .collect();
    assert_eq!(odd.iter().map(|r| r["value"].clone()).collect::<Vec<_>>(), [json!(1)]);
    // a deletion goes to the hook that asks for them
    let (_, d0) = call(&app, "GET", "/db/d0", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/d0?rev={}", d0["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    let t0 = Instant::now();
    loop {
        let del: Vec<Value> = deliveries("_design/h/all")
            .iter()
            .flat_map(|(_, b)| b["results"].as_array().unwrap().clone())
            .filter(|r| r["deleted"] == true)
            .collect();
        if !del.is_empty() {
            assert_eq!(del[0]["doc"]["_deleted"], true);
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // the listing: the hook without its secret fails; the malformed ones are invalid
    let t0 = Instant::now();
    loop {
        let (_, v) = call(&app, "GET", "/db/_hooks", None).await;
        let list = v["hooks"].as_array().unwrap().clone();
        let by = |n: &str| {
            list.iter()
                .find(|x| x["name"] == n || x["hook"].as_str().is_some_and(|h| h.ends_with(n)))
                .cloned()
        };
        let invalid = list.iter().filter(|x| x["state"] == "invalid").count();
        if invalid == 3
            && by("nosecret").is_some_and(|x| x["last_error"].as_str().is_some_and(|e| e.contains("secret.missing")))
        {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // resets: from 0 sends everything again; from now nothing; an unknown hook, a bad method
    let before = deliveries("_design/h/odd").len();
    let (s, v) = call(&app, "POST", "/db/_hooks/h/odd?since=0", None).await;
    assert_eq!(s, 200, "{v}");
    let t0 = Instant::now();
    while deliveries("_design/h/odd").len() == before {
        assert!(t0.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (s, v) = call(&app, "POST", "/db/_hooks/h/odd?since=now", None).await;
    assert_eq!(s, 200, "{v}");
    let seq = v["since"].as_str().unwrap().to_string();
    let (s, _) = call(&app, "POST", &format!("/db/_hooks/h/odd?since={seq}"), None).await;
    assert_eq!(s, 200);
    assert_eq!(call(&app, "POST", "/db/_hooks/h/nonesuch", None).await.0, 404);
    assert_eq!(call(&app, "DELETE", "/db/_hooks", None).await.0, 405);
    assert_eq!(call(&app, "GET", "/db/_hooks/a/b/c", None).await.0, 404);
    // hosts not allowed
    let (s, _) = call(
        &app,
        "PUT",
        "/_node/_local/_config/hooks/allowed_hosts",
        Some(json!("example.org")),
    )
    .await;
    assert_eq!(s, 200);
    call(&app, "PUT", "/db/d9", Some(json!({"n": 9}))).await;
    let t0 = Instant::now();
    loop {
        let (_, v) = call(&app, "GET", "/db/_hooks", None).await;
        if v["hooks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["last_error"].as_str().is_some_and(|e| e.contains("allowed_hosts")))
        {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A server in memory, its hooks running, with these `[hooks]` settings.
fn server(settings: &[(&str, &str)]) -> axum::Router {
    let couch = Couch::new(fairdb_http::Config {
        ini: settings
            .iter()
            .map(|(k, v)| ("hooks".to_string(), k.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    })
    .unwrap();
    fairdb_http::start_hooks(&couch);
    router(couch)
}

/// Where a hook to `url` gets: its `last_error`, or none once it has delivered.
async fn outcome(app: &axum::Router, db: &str, url: &str) -> Option<String> {
    call(app, "PUT", &format!("/{db}"), None).await;
    call(app, "PUT", &format!("/{db}/a"), Some(json!({"n": 1}))).await;
    let hooks = json!({"hooks": {"h": {"url": url, "since": 0}}});
    let (s, v) = call(app, "PUT", &format!("/{db}/_design/h"), Some(hooks)).await;
    assert_eq!(s, 201, "{v}");
    let t0 = Instant::now();
    loop {
        let (_, v) = call(app, "GET", &format!("/{db}/_hooks"), None).await;
        let h = &v["hooks"][0];
        if let Some(e) = h["last_error"].as_str() {
            return Some(e.to_string());
        }
        if h["delivered"].as_u64() > Some(0) {
            return None;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A listener that answers every request with `head`, and how many came.
fn answering(head: String) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = n.clone();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = s.read(&mut buf);
            let _ = s.write_all(head.as_bytes());
        }
    });
    (port, n)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_addresses_have_to_be_named() {
    let ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (port, came) = answering(ok.into());
    let seen = || came.load(std::sync::atomic::Ordering::SeqCst);
    // by default: neither by address, nor by a name that leads to one
    let app = server(&[]);
    for (db, host) in [("a", "127.0.0.1"), ("b", "localhost")] {
        let e = outcome(&app, db, &format!("http://{host}:{port}/")).await.unwrap();
        assert!(e.contains("private address"), "{e}");
    }
    assert_eq!(seen(), 0);
    // named, or all of them allowed
    let app = server(&[("allowed_hosts", "*, localhost")]);
    assert_eq!(outcome(&app, "a", &format!("http://localhost:{port}/")).await, None);
    let app = server(&[("allow_private", "true")]);
    assert_eq!(outcome(&app, "a", &format!("http://127.0.0.1:{port}/")).await, None);
    // a redirect is held to the same: from a named host to one that is not
    let before = seen();
    let (via, _) = answering(format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://localhost:{port}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ));
    for hosts in ["127.0.0.1", "*, 127.0.0.1"] {
        let app = server(&[("allowed_hosts", hosts)]);
        let e = outcome(&app, "a", &format!("http://127.0.0.1:{via}/")).await.unwrap();
        assert!(e.contains("allowed_hosts"), "{e}");
    }
    assert_eq!(seen(), before);
}
