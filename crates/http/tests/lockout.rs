//! Login lockouts (`[chttpd_auth_lockout]`): per address, name and salt, through Basic
//! credentials and `POST /_session`; addresses behind trusted proxies; FairDB's per-address
//! `ip_threshold`; a flood of names does not reset the others' counts.

use axum::body::Body;
use axum::http::Request;
use base64::Engine;
use fairdb_http::{router, Config, Couch, Peer};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const LOCKED: &str = "Account is temporarily locked due to multiple authentication failures";

fn server(ini: &[(&str, &str, &str)]) -> axum::Router {
    router(
        Couch::new(Config {
            admins: vec![("adm".into(), "pass".into()), ("lock".into(), "pw".into())],
            ini: ini
                .iter()
                .map(|(s, k, v)| (s.to_string(), k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        })
        .unwrap(),
    )
}

fn basic(name: &str, pass: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{name}:{pass}"))
    )
}

/// A request from `peer`, with the given headers.
async fn send(
    app: &axum::Router,
    peer: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (u16, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let mut req = b
        .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
        .unwrap();
    req.extensions_mut()
        .insert(Peer(format!("{peer}:5000").parse().unwrap()));
    let resp = app.clone().oneshot(req).await.unwrap();
    let s = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn basic_get(app: &axum::Router, peer: &str, name: &str, pass: &str) -> (u16, Value) {
    send(
        app,
        peer,
        "GET",
        "/_all_dbs",
        None,
        &[("authorization", &basic(name, pass))],
    )
    .await
}

async fn login(app: &axum::Router, peer: &str, name: &str, pass: &str, xff: Option<&str>) -> (u16, Value) {
    let h: Vec<(&str, &str)> = xff.map(|x| vec![("x-forwarded-for", x)]).unwrap_or_default();
    send(
        app,
        peer,
        "POST",
        "/_session",
        Some(json!({"name": name, "password": pass})),
        &h,
    )
    .await
}

#[tokio::test]
async fn session_logins_are_counted() {
    let app = server(&[("chttpd_auth_lockout", "threshold", "3")]);
    for _ in 0..3 {
        assert_eq!(login(&app, "203.0.113.5", "lock", "bad", None).await.0, 401);
    }
    let (s, v) = login(&app, "203.0.113.5", "lock", "pw", None).await;
    assert_eq!((s, v["reason"].as_str()), (403, Some(LOCKED)));
    // the same count stops Basic credentials from that address
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 403);
}

#[tokio::test]
async fn other_addresses_are_not_locked_out() {
    let app = server(&[("chttpd_auth_lockout", "threshold", "3")]);
    for _ in 0..3 {
        assert_eq!(basic_get(&app, "203.0.113.5", "lock", "bad").await.0, 401);
    }
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 403);
    // the real user, elsewhere, still gets in
    assert_eq!(basic_get(&app, "198.51.100.9", "lock", "pw").await.0, 200);
    assert_eq!(login(&app, "198.51.100.9", "lock", "pw", None).await.0, 200);
}

#[tokio::test]
async fn forwarded_addresses_from_trusted_proxies() {
    let app = server(&[("chttpd_auth_lockout", "threshold", "2")]);
    // behind a proxy on this machine (trusted by default): the forwarded client counts
    for _ in 0..2 {
        let (s, _) = login(&app, "127.0.0.1", "lock", "bad", Some("203.0.113.5")).await;
        assert_eq!(s, 401);
    }
    assert_eq!(login(&app, "127.0.0.1", "lock", "pw", Some("203.0.113.5")).await.0, 403);
    assert_eq!(
        login(&app, "127.0.0.1", "lock", "pw", Some("198.51.100.9")).await.0,
        200
    );
    // the last untrusted hop is the client: one it put in front does not change it
    let (s, _) = login(&app, "127.0.0.1", "lock", "pw", Some("192.0.2.1, 203.0.113.5")).await;
    assert_eq!(s, 403);
    // a client on the internet cannot name another address
    for _ in 0..2 {
        login(&app, "203.0.113.77", "lock", "bad", Some("192.0.2.200")).await;
    }
    let (s, _) = login(&app, "203.0.113.77", "lock", "pw", Some("192.0.2.201")).await;
    assert_eq!(s, 403);

    // trusted_proxies = none: the peer is the client, whatever it forwards
    let app = server(&[
        ("chttpd_auth_lockout", "threshold", "2"),
        ("chttpd", "trusted_proxies", "none"),
    ]);
    for _ in 0..2 {
        login(&app, "127.0.0.1", "lock", "bad", Some("203.0.113.5")).await;
    }
    assert_eq!(
        login(&app, "127.0.0.1", "lock", "pw", Some("198.51.100.9")).await.0,
        403
    );

    // a listed proxy
    let app = server(&[
        ("chttpd_auth_lockout", "threshold", "2"),
        ("chttpd", "trusted_proxies", "198.51.100.0/24"),
    ]);
    for _ in 0..2 {
        login(&app, "198.51.100.1", "lock", "bad", Some("203.0.113.5")).await;
    }
    assert_eq!(
        login(&app, "198.51.100.1", "lock", "pw", Some("203.0.113.6")).await.0,
        200
    );
    assert_eq!(
        login(&app, "198.51.100.1", "lock", "pw", Some("203.0.113.5")).await.0,
        403
    );
}

#[tokio::test]
async fn ip_threshold_stops_spraying() {
    let app = server(&[
        ("chttpd_auth_lockout", "threshold", "5"),
        ("chttpd_auth_lockout", "ip_threshold", "4"),
    ]);
    for name in ["a", "b", "c", "d"] {
        assert_eq!(basic_get(&app, "203.0.113.5", name, "guess").await.0, 401);
    }
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 403);
    assert_eq!(basic_get(&app, "198.51.100.9", "lock", "pw").await.0, 200);
    // off by default
    let app = server(&[]);
    for name in ["a", "b", "c", "d", "e", "f"] {
        basic_get(&app, "203.0.113.5", name, "guess").await;
    }
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 200);
}

#[tokio::test]
async fn a_flood_of_names_keeps_counts() {
    let app = server(&[
        ("chttpd_auth_lockout", "threshold", "2"),
        ("chttpd_auth_lockout", "max_objects", "20"),
    ]);
    for _ in 0..2 {
        basic_get(&app, "203.0.113.5", "lock", "bad").await;
    }
    // more junk names than are tracked, after the lockout: junk goes, the lockout stays
    for i in 0..30 {
        basic_get(&app, "198.51.100.9", &format!("junk{i}"), "x").await;
    }
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 403);
}

#[tokio::test]
async fn warn_and_off() {
    let app = server(&[
        ("chttpd_auth_lockout", "threshold", "2"),
        ("chttpd_auth_lockout", "mode", "warn"),
    ]);
    for _ in 0..3 {
        assert_eq!(basic_get(&app, "203.0.113.5", "lock", "bad").await.0, 401);
    }
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 200);
    let app = server(&[
        ("chttpd_auth_lockout", "threshold", "2"),
        ("chttpd_auth_lockout", "mode", "off"),
    ]);
    for _ in 0..3 {
        basic_get(&app, "203.0.113.5", "lock", "bad").await;
    }
    assert_eq!(basic_get(&app, "203.0.113.5", "lock", "pw").await.0, 200);
}
