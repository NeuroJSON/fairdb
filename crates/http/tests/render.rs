//! Show and list functions (`_show`, `_list`): documents and view rows rendered by
//! JavaScript, with ETags, the function's headers and codes, and the errors of bad paths.

use axum::body::Body;
use axum::http::Request;
use fairdb_http::{router, Couch};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// Status, headers and body text.
async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (u16, axum::http::HeaderMap, String) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app
        .clone()
        .oneshot(
            b.body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let s = resp.status().as_u16();
    let h = resp.headers().clone();
    let t = resp.into_body().collect().await.unwrap().to_bytes();
    (s, h, String::from_utf8_lossy(&t).into_owned())
}

async fn setup() -> axum::Router {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/db", None, &[]).await;
    let docs = json!({"docs": [
        {"_id": "a", "title": "Alpha", "n": 1},
        {"_id": "b", "title": "Beta", "n": 2},
        {"_id": "c", "title": "Gamma", "n": 3}
    ]});
    call(&app, "POST", "/db/_bulk_docs", Some(docs), &[]).await;
    let ddoc = json!({
        "shows": {
            "title": "function(doc, req) { if (!doc) return {code: 404, body: 'none ' + (req.id || '')}; return {headers: {'X-N': '' + doc.n}, body: '<h1>' + doc.title + '</h1>'}; }",
            "json": "function(doc, req) { return {json: {id: doc && doc._id, q: req.query}}; }",
            "bin": "function(doc, req) { return {base64: 'aGk=', headers: {'Content-Type': 'application/octet-stream'}}; }"
        },
        "lists": {
            "titles": "function(head, req) { start({code: 200, headers: {'Content-Type': 'text/plain'}}); var r, out = ['total ' + head.total_rows]; while (r = getRow()) { out.push(r.key + '=' + (r.value || r.id)); } return out.join('\\n'); }",
            "plain": "function(head, req) { var r, n = 0; while (r = getRow()) n++; send('rows ' + n); }"
        },
        "views": {"by_n": {"map": "function(d) { emit(d.n, d.title); }"}}
    });
    call(&app, "PUT", "/db/_design/r", Some(ddoc), &[]).await;
    let other = json!({"views": {"titles": {"map": "function(d) { emit(d.title, null); }"}}});
    call(&app, "PUT", "/db/_design/o", Some(other), &[]).await;
    app
}

#[tokio::test]
async fn shows() {
    let app = setup().await;
    let (s, h, body) = call(&app, "GET", "/db/_design/r/_show/title/a", None, &[]).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body, "<h1>Alpha</h1>");
    assert_eq!(h["x-n"], "1");
    assert_eq!(h["vary"], "Accept");
    let etag = h["etag"].to_str().unwrap().to_string();
    // the same request again: not modified
    let (s, _, _) = call(
        &app,
        "GET",
        "/db/_design/r/_show/title/a",
        None,
        &[("if-none-match", &etag)],
    )
    .await;
    assert_eq!(s, 304);
    // another Accept is another ETag
    let (s, h, _) = call(
        &app,
        "GET",
        "/db/_design/r/_show/title/a",
        None,
        &[("if-none-match", &etag), ("accept", "text/plain")],
    )
    .await;
    assert_eq!(s, 200);
    assert_ne!(h["etag"].to_str().unwrap(), etag);
    // no document, or a missing one: the function gets null
    let (s, _, body) = call(&app, "GET", "/db/_design/r/_show/title", None, &[]).await;
    assert_eq!((s, body.as_str()), (404, "none "));
    let (s, _, body) = call(&app, "GET", "/db/_design/r/_show/title/zzz", None, &[]).await;
    assert_eq!((s, body.as_str()), (404, "none zzz"));
    // JSON and binary answers; POST works too
    let (s, h, body) = call(&app, "POST", "/db/_design/r/_show/json/b?x=1", Some(json!({})), &[]).await;
    assert_eq!(s, 200, "{body}");
    assert!(h["content-type"].to_str().unwrap().starts_with("application/json"));
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v, json!({"id": "b", "q": {"x": "1"}}));
    let (s, h, body) = call(&app, "GET", "/db/_design/r/_show/bin/a", None, &[]).await;
    assert_eq!((s, body.as_str()), (200, "hi"));
    assert_eq!(h["content-type"], "application/octet-stream");
    // errors
    assert_eq!(call(&app, "GET", "/db/_design/r/_show/nope/a", None, &[]).await.0, 404);
    assert_eq!(
        call(&app, "GET", "/db/_design/zz/_show/title/a", None, &[]).await.0,
        404
    );
    assert_eq!(
        call(&app, "DELETE", "/db/_design/r/_show/title/a", None, &[]).await.0,
        405
    );
}

#[tokio::test]
async fn lists() {
    let app = setup().await;
    let (s, h, body) = call(&app, "GET", "/db/_design/r/_list/titles/by_n", None, &[]).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(h["content-type"], "text/plain");
    assert_eq!(body, "total 3\n1=Alpha\n2=Beta\n3=Gamma");
    // with the view's query parameters
    let (_, _, body) = call(
        &app,
        "GET",
        "/db/_design/r/_list/titles/by_n?startkey=2&limit=1",
        None,
        &[],
    )
    .await;
    assert_eq!(body, "total 3\n2=Beta");
    // over _all_docs, and over another design document's view
    let (_, _, body) = call(&app, "GET", "/db/_design/r/_list/titles/_all_docs", None, &[]).await;
    assert!(
        body.starts_with("total 5\n_design/o=") && body.contains("\na=[object Object]"),
        "{body}"
    );
    let (s, _, body) = call(&app, "GET", "/db/_design/r/_list/titles/o/titles", None, &[]).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body, "total 3\nAlpha=a\nBeta=b\nGamma=c");
    // send() without start(): JSON by default
    let (s, h, body) = call(&app, "GET", "/db/_design/r/_list/plain/by_n", None, &[]).await;
    assert_eq!((s, body.as_str()), (200, "rows 3"));
    assert!(h["content-type"].to_str().unwrap().contains("json"), "{h:?}");
    // errors
    assert_eq!(
        call(&app, "GET", "/db/_design/r/_list/nope/by_n", None, &[]).await.0,
        404
    );
    assert_eq!(call(&app, "GET", "/db/_design/r/_list/titles", None, &[]).await.0, 404);
    assert_eq!(
        call(&app, "GET", "/db/_design/zz/_list/titles/by_n", None, &[]).await.0,
        404
    );
    assert_eq!(
        call(&app, "DELETE", "/db/_design/r/_list/titles/by_n", None, &[])
            .await
            .0,
        405
    );
}
