//! Full-text search over HTTP: `_search` (dreyfus) and `_nouveau` (CouchDB's Elixir suite
//! covers the basics; these cover the query syntax, sharded databases and updates).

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

fn enc(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

async fn setup(db: &str) -> axum::Router {
    setup_q(db, "").await
}

async fn setup_q(db: &str, q: &str) -> axum::Router {
    let app = router(Couch::in_memory());
    let (s, _) = call(&app, "PUT", &format!("{db}{q}"), None).await;
    assert_eq!(s, 201);
    let docs = json!([
        {"_id": "ds001", "name": "Balloon Analog Risk Task", "subjects": 16, "modality": "MRI",
         "desc": "Subjects inflated virtual balloons. The task measures risk taking."},
        {"_id": "ds002", "name": "Classification learning", "subjects": 17, "modality": "MRI",
         "desc": "Probabilistic classification learning with weather prediction."},
        {"_id": "ds003", "name": "Rhyme judgment", "subjects": 13, "modality": "EEG",
         "desc": "Subjects judged whether two words rhyme."},
        {"_id": "ds004", "name": "Mixed-gambles task", "subjects": 16, "modality": "MEG",
         "desc": "Gambles with risk: a balloon of money."},
    ]);
    call(&app, "POST", &format!("{db}/_bulk_docs"), Some(json!({"docs": docs}))).await;
    let (s, _) = call(
        &app,
        "PUT",
        &format!("{db}/_design/s"),
        Some(json!({
            "indexes": {"ds": {
                "analyzer": {"name": "perfield", "default": "standard", "fields": {"modality": "keyword"}},
                "index": "function(doc) {
                    index('default', doc.name + ' ' + doc.desc);
                    index('name', doc.name, {store: true});
                    index('desc', doc.desc, {store: true});
                    index('modality', doc.modality, {facet: true, store: true});
                    index('subjects', doc.subjects, {store: true});
                }"
            }},
            "nouveau": {"ds": {
                "index": "function(doc) {
                    index('text', 'desc', doc.desc);
                    index('string', 'modality', doc.modality, {store: true});
                    index('double', 'subjects', doc.subjects);
                }"
            }}
        })),
    )
    .await;
    assert_eq!(s, 201);
    app
}

fn ids(v: &Value, rows: &str) -> Vec<String> {
    v[rows]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

async fn search(app: &axum::Router, db: &str, q: &str, extra: &str) -> (u16, Value) {
    call(
        app,
        "GET",
        &format!("{db}/_design/s/_search/ds?q={}{extra}", enc(q)),
        None,
    )
    .await
}

#[tokio::test]
async fn query_syntax() {
    let app = setup("/db").await;
    let found = |q: &'static str| {
        let app = app.clone();
        async move {
            let (s, v) = search(&app, "/db", q, "").await;
            assert_eq!(s, 200, "{q}: {v}");
            let mut i = ids(&v, "rows");
            i.sort();
            i
        }
    };
    // the default field, analyzed (stop words and case left out)
    assert_eq!(found("balloon").await, ["ds001", "ds004"]);
    assert_eq!(found("desc:RISK AND desc:balloon").await, ["ds004"]);
    assert_eq!(found("desc:RISK AND desc:balloon*").await, ["ds001", "ds004"]);
    assert_eq!(found("desc:risk -name:task").await, Vec::<String>::new());
    assert_eq!(found("desc:\"risk taking\"").await, ["ds001"]);
    assert_eq!(found("desc:\"taking risk\"~2").await, ["ds001"]);
    assert_eq!(found("desc:balloo*").await, ["ds001", "ds004"]);
    assert_eq!(found("desc:rh?me").await, ["ds003"]);
    assert_eq!(found("desc:rhime~1").await, ["ds003"]);
    assert_eq!(found("desc:/clas+ification/").await, ["ds002"]);
    // keyword analyzer: whole and case-sensitive
    assert_eq!(found("modality:MRI").await, ["ds001", "ds002"]);
    assert_eq!(found("modality:mri").await, Vec::<String>::new());
    // numbers: exact, ranges, open and exclusive ends
    assert_eq!(found("subjects:16").await, ["ds001", "ds004"]);
    assert_eq!(found("subjects:[14 TO 17}").await, ["ds001", "ds004"]);
    assert_eq!(found("subjects:{16 TO *]").await, ["ds002"]);
    assert_eq!(found("*:*").await, ["ds001", "ds002", "ds003", "ds004"]);
    // a field nothing indexed
    assert_eq!(found("missing:x").await, Vec::<String>::new());
    let (s, v) = search(&app, "/db", "desc:(", "").await;
    assert_eq!((s, v["error"].as_str()), (400, Some("bad_request")));
}

#[tokio::test]
async fn sorting_paging_facets() {
    let app = setup("/db").await;
    let (_, v) = search(
        &app,
        "/db",
        "*:*",
        &format!("&sort={}", enc("[\"-subjects<number>\",\"name<string>\"]")),
    )
    .await;
    assert_eq!(ids(&v, "rows"), ["ds002", "ds001", "ds004", "ds003"]);
    // page by page with bookmarks: every document once
    let mut seen = Vec::new();
    let mut bookmark = String::new();
    loop {
        let (_, v) = search(
            &app,
            "/db",
            "*:*",
            &format!("&limit=1&sort=%22subjects%22&bookmark={bookmark}"),
        )
        .await;
        let page = ids(&v, "rows");
        if page.is_empty() {
            break;
        }
        seen.extend(page);
        bookmark = v["bookmark"].as_str().unwrap().to_string();
    }
    assert_eq!(seen, ["ds003", "ds001", "ds004", "ds002"]);
    let (_, v) = search(
        &app,
        "/db",
        "*:*",
        &format!(
            "&limit=0&counts={}&ranges={}",
            enc("[\"modality\"]"),
            enc(r#"{"subjects": {"small": "[0 TO 15]", "large": "{15 TO Infinity]"}}"#)
        ),
    )
    .await;
    assert_eq!(v["counts"], json!({"modality": {"MRI": 2, "EEG": 1, "MEG": 1}}));
    assert_eq!(v["ranges"], json!({"subjects": {"small": 1, "large": 3}}));
    assert_eq!(v["total_rows"], 4);
    // stored fields, some of them; highlights
    let (_, v) = search(
        &app,
        "/db",
        "desc:rhyme",
        &format!(
            "&include_fields={}&highlight_fields={}",
            enc("[\"name\"]"),
            enc("[\"desc\"]")
        ),
    )
    .await;
    let row = &v["rows"][0];
    assert_eq!(row["fields"], json!({"name": "Rhyme judgment"}));
    assert_eq!(
        row["highlights"]["desc"][0],
        "Subjects judged whether two words <em>rhyme</em>."
    );
}

#[tokio::test]
async fn follows_the_database() {
    let app = setup("/db").await;
    let (_, v) = search(&app, "/db", "desc:weather", "").await;
    assert_eq!(ids(&v, "rows"), ["ds002"]);
    let (_, doc) = call(&app, "GET", "/db/ds002", None).await;
    let mut doc = doc;
    doc["desc"] = json!("Probabilistic learning, no forecast.");
    call(&app, "PUT", "/db/ds002", Some(doc)).await;
    let (_, v) = search(&app, "/db", "desc:weather", "").await;
    assert_eq!(ids(&v, "rows"), Vec::<String>::new());
    let (_, v) = search(&app, "/db", "desc:forecast", "").await;
    assert_eq!(ids(&v, "rows"), ["ds002"]);
    // stale=ok answers from the index as it is
    call(
        &app,
        "PUT",
        "/db/ds005",
        Some(json!({"name": "n", "desc": "forecast again", "modality": "MRI", "subjects": 1})),
    )
    .await;
    let (_, v) = search(&app, "/db", "desc:forecast", "&stale=ok").await;
    assert_eq!(v["total_rows"], 1);
    let (_, v) = search(&app, "/db", "desc:forecast", "").await;
    assert_eq!(v["total_rows"], 2);
    let (_, info) = call(&app, "GET", "/db/_design/s/_search_info/ds", None).await;
    assert_eq!(info["search_index"]["doc_count"], 5);
    assert_eq!(info["search_index"]["updates_pending"]["total"], 0);
    // a deleted design document's index goes with a cleanup
    let (_, d) = call(&app, "GET", "/db/_design/s", None).await;
    call(
        &app,
        "DELETE",
        &format!("/db/_design/s?rev={}", d["_rev"].as_str().unwrap()),
        None,
    )
    .await;
    let (s, _) = call(&app, "POST", "/db/_search_cleanup", Some(json!({}))).await;
    assert_eq!(s, 202);
    let (s, _) = search(&app, "/db", "*:*", "").await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn sharded_databases_merge() {
    let app = setup_q("/sharded", "?q=3").await;
    let db = "/sharded";
    let (s, v) = search(&app, db, "*:*", &format!("&limit=2&sort={}", enc("\"-subjects\""))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["total_rows"], 4);
    assert_eq!(ids(&v, "rows"), ["ds002", "ds001"]);
    let (_, v2) = search(
        &app,
        db,
        "*:*",
        &format!(
            "&limit=2&sort={}&bookmark={}",
            enc("\"-subjects\""),
            v["bookmark"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(ids(&v2, "rows"), ["ds004", "ds003"]);
    let (_, v) = search(&app, db, "*:*", &format!("&limit=0&counts={}", enc("[\"modality\"]"))).await;
    assert_eq!(v["counts"]["modality"]["MRI"], 2);
}

#[tokio::test]
async fn nouveau_and_analyzers() {
    let app = setup("/db").await;
    let (s, v) = call(
        &app,
        "POST",
        "/db/_design/s/_nouveau/ds",
        Some(json!({"q": "desc:risk AND subjects:[10 TO 16]", "sort": "-modality", "include_docs": true})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let hits: Vec<&str> = v["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert_eq!(hits, ["ds001", "ds004"]);
    assert_eq!(v["hits"][0]["fields"], json!({"modality": "MRI"}));
    assert_eq!(v["hits"][0]["doc"]["name"], "Balloon Analog Risk Task");
    assert_eq!(v["total_hits_relation"], "EQUAL_TO");
    let (_, v) = call(
        &app,
        "POST",
        "/_search_analyze",
        Some(json!({"analyzer": "english", "text": "The Running Dogs"})),
    )
    .await;
    assert_eq!(v["tokens"], json!(["run", "dog"]));
    let (s, _) = call(
        &app,
        "POST",
        "/_nouveau_analyze",
        Some(json!({"analyzer": "nonesuch", "text": "x"})),
    )
    .await;
    assert_eq!(s, 400);
    let (_, v) = call(&app, "GET", "/db/_index_info?type=nouveau", None).await;
    assert_eq!(v["nouveau_indexes"][0]["name"], "ds");
    assert_eq!(v["search_indexes"], json!([]));
}

#[tokio::test]
async fn mango_text_and_nouveau_indexes() {
    let app = setup("/db").await;
    let (s, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"type": "text", "name": "t", "ddoc": "mt", "index": {}})),
    )
    .await;
    assert_eq!((s, v["result"].as_str()), (200, Some("created")), "{v}");
    let (_, v) = call(&app, "GET", "/db/_index", None).await;
    let kinds: Vec<&str> = v["indexes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["special", "text"]);
    let find = |body: Value| {
        let app = app.clone();
        async move { call(&app, "POST", "/db/_find", Some(body)).await }
    };
    // a range and a sort: answered by the text index, checked against the selector
    let (s, v) =
        find(json!({"selector": {"subjects": {"$gte": 16}}, "sort": [{"subjects:number": "desc"}], "fields": ["_id"]}))
            .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"], json!([{"_id": "ds002"}, {"_id": "ds001"}, {"_id": "ds004"}]));
    // $text searches the strings of the whole document
    let (_, v) = find(json!({"selector": {"$text": "rhyme"}, "fields": ["_id"]})).await;
    assert_eq!(v["docs"], json!([{"_id": "ds003"}]));
    // pages by bookmark
    let (_, p1) = find(json!({"selector": {"modality": {"$in": ["MRI", "MEG"]}}, "limit": 2, "fields": ["_id"]})).await;
    let (_, p2) = find(json!({"selector": {"modality": {"$in": ["MRI", "MEG"]}}, "limit": 2, "fields": ["_id"], "bookmark": p1["bookmark"]})).await;
    let mut all: Vec<Value> = p1["docs"].as_array().unwrap().clone();
    all.extend(p2["docs"].as_array().unwrap().iter().cloned());
    all.sort_by_key(|d| d["_id"].as_str().unwrap().to_string());
    assert_eq!(
        all,
        [
            json!({"_id": "ds001"}),
            json!({"_id": "ds002"}),
            json!({"_id": "ds004"})
        ]
    );
    let (_, e) = call(
        &app,
        "POST",
        "/db/_explain",
        Some(json!({"selector": {"name": {"$beginsWith": "Rhy"}}})),
    )
    .await;
    assert_eq!(e["index"]["type"], "text");
    assert_eq!(e["query"], "(name_3astring:Rhy*)");
    // a nouveau index, after the text index is gone
    let (s, _) = call(&app, "DELETE", "/db/_index/mt/text/t", None).await;
    assert_eq!(s, 200);
    let (s, _) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"type": "nouveau", "index": {"fields": [{"name": "modality", "type": "string"}, {"name": "subjects", "type": "number"}]}})),
    )
    .await;
    assert_eq!(s, 200);
    let (_, v) = find(json!({"selector": {"modality": "EEG", "subjects": {"$lt": 20}}, "fields": ["_id"]})).await;
    assert_eq!(v["docs"], json!([{"_id": "ds003"}]));
    let (_, e) = call(
        &app,
        "POST",
        "/db/_explain",
        Some(json!({"selector": {"modality": "EEG"}})),
    )
    .await;
    assert_eq!(e["index"]["type"], "nouveau");
}

#[tokio::test]
async fn best_kept_with_ties_across_pages() {
    // 3,000 documents in scrambled order and three batches (several segments), all scoring
    // the same: pages of the best must follow the full order (score, then id), as must a
    // sort on a number with many ties
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/t", None).await;
    call(
        &app,
        "PUT",
        "/t/_design/s",
        Some(json!({"indexes": {"ds": {"index": "function(d) { index('default', d.word); index('n', d.n); }"}}})),
    )
    .await;
    let n_of = |i: usize| (i * 7) % 37;
    for batch in 0..3 {
        let docs: Vec<Value> = (0..1000)
            .map(|k| {
                let i = (batch * 1000 + k) * 7919 % 3000;
                json!({"_id": format!("d{i:04}"), "word": "same", "n": n_of(i)})
            })
            .collect();
        call(&app, "POST", "/t/_bulk_docs", Some(json!({"docs": docs}))).await;
        let (s, _) = search(&app, "/t", "same", "&limit=1").await;
        assert_eq!(s, 200);
    }
    let pages = |q: &'static str, extra: String, size: usize| {
        let app = app.clone();
        async move {
            let mut all = Vec::new();
            let mut bookmark = String::new();
            loop {
                let more = format!(
                    "&limit={size}{extra}{}",
                    if bookmark.is_empty() {
                        String::new()
                    } else {
                        format!("&bookmark={bookmark}")
                    }
                );
                let (s, v) = search(&app, "/t", q, &more).await;
                assert_eq!(s, 200, "{v}");
                let got = ids(&v, "rows");
                if got.is_empty() {
                    break;
                }
                all.extend(got);
                bookmark = v["bookmark"].as_str().unwrap().to_string();
            }
            all
        }
    };
    let mut by_id: Vec<usize> = (0..3000).collect();
    let name = |i: &usize| format!("d{i:04}");
    assert_eq!(
        pages("same", String::new(), 200).await,
        by_id.iter().map(name).collect::<Vec<_>>()
    );
    by_id.sort_by_key(|&i| (std::cmp::Reverse(n_of(i)), i));
    let desc: Vec<String> = by_id.iter().map(name).collect();
    assert_eq!(
        pages("same", format!("&sort={}", enc("\"-n<number>\"")), 75).await,
        desc
    );
    by_id.sort_by_key(|&i| (n_of(i), i));
    let asc: Vec<String> = by_id.iter().map(name).collect();
    assert_eq!(pages("same", format!("&sort={}", enc("\"n<number>\"")), 75).await, asc);
    // the id, reversed, after the score
    let (_, v) = search(
        &app,
        "/t",
        "same",
        &format!("&limit=3&sort={}", enc("[\"<score>\",\"-<doc>\"]")),
    )
    .await;
    assert_eq!(ids(&v, "rows"), ["d2999", "d2998", "d2997"]);
}

/// Prefixes, wildcards, ranges, regular expressions and fuzzy terms read the terms they can
/// match (from a prefix, or a whole field in slices on threads): every term is found,
/// whatever it starts with, across segments, as a plain filter of all the terms finds it.
#[tokio::test]
async fn term_expansions_find_every_term() {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/t", None).await;
    call(
        &app,
        "PUT",
        "/t/_design/s",
        Some(json!({"indexes": {"ds": {
            "analyzer": {"name": "perfield", "default": "keyword"},
            "index": "function(d) { index('w', d.w); }"}}})),
    )
    .await;
    // words starting before digits, with digits, at every letter, past 'v', and beyond ASCII
    let mut words: Vec<String> = Vec::new();
    for first in [
        "!", "-", "0", "1", "5", "9", "a", "b", "f", "k", "q", "u", "v", "w", "x", "z", "~", "é", "ж", "語",
    ] {
        for rest in ["", "t1w", "xt1wx", "_t1w.nii.gz", "bold"] {
            words.push(format!("{first}{rest}"));
        }
    }
    for (b, chunk) in words.chunks(30).enumerate() {
        let docs: Vec<Value> = chunk
            .iter()
            .enumerate()
            .map(|(i, w)| json!({"_id": format!("d{b}_{i}"), "w": w}))
            .collect();
        call(&app, "POST", "/t/_bulk_docs", Some(json!({"docs": docs}))).await;
        // a search between batches: several segments
        search(&app, "/t", "w:a", "&limit=1").await;
    }
    let count = |q: String| {
        let app = app.clone();
        async move {
            let (s, v) = search(&app, "/t", &q, "&limit=0").await;
            assert_eq!(s, 200, "{q}: {v}");
            v["total_rows"].as_u64().unwrap() as usize
        }
    };
    let wild = |p: &str, w: &str| {
        let re = regex::Regex::new(&format!(
            "^{}$",
            regex::escape(p).replace("\\*", ".*").replace("\\?", ".")
        ))
        .unwrap();
        re.is_match(w)
    };
    for p in [
        "*t1w*", "*", "*.nii.gz", "?t1w", "z*", "é*", "*bold", "语*", "語*", "1?1w*", "*w",
    ] {
        let want = words.iter().filter(|w| wild(p, w)).count();
        assert!(want > 0 || p == "语*", "{p}");
        assert_eq!(count(format!("w:{p}")).await, want, "{p}");
    }
    for p in ["v", "w", "x", "ж", "0"] {
        let want = words.iter().filter(|w| w.starts_with(p)).count();
        assert_eq!(count(format!("w:{p}*")).await, want, "{p}*");
    }
    for (q, lo, hi, li, hi_inc) in [
        ("[b TO k]", "b", "k", true, true),
        ("{b TO k}", "b", "k", false, false),
        ("[v TO *]", "v", "\u{10FFFF}", true, true),
        ("{* TO c]", "", "c", true, true),
        ("{a TO az}", "a", "az", false, false),
    ] {
        let want = words
            .iter()
            .filter(|w| {
                let w = w.as_str();
                (if li { w >= lo } else { w > lo }) && (if hi_inc { w <= hi } else { w < hi })
            })
            .count();
        assert_eq!(count(format!("w:{q}")).await, want, "{q}");
    }
    let re = regex::Regex::new("^[a-c]t1w$").unwrap();
    assert_eq!(
        count("w:/[a-c]t1w/".into()).await,
        words.iter().filter(|w| re.is_match(w)).count()
    );
    assert_eq!(count("w:bt1x~1".into()).await, 1);
}

/// Groups, drilldown, ranges and counts, merged across shards; Nouveau's ranges and top_n;
/// malformed ranges refused.
#[tokio::test]
async fn groups_drilldown_and_ranges_across_shards() {
    for q in ["", "?q=3"] {
        let app = setup_q("/g", q).await;
        // groups by modality, each with its best one
        let (s, v) = search(
            &app,
            "/g",
            "*:*",
            &format!(
                "&group_field=modality&group_limit=1&group_sort={}",
                enc("\"-subjects\"")
            ),
        )
        .await;
        assert_eq!(s, 200, "{q}: {v}");
        assert_eq!(v["total_rows"], 4, "{q}: {v}");
        let groups = v["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 3, "{q}: {v}");
        let mri = groups.iter().find(|g| g["by"] == "MRI").unwrap();
        assert_eq!(mri["total_rows"], 2, "{q}: {v}");
        assert_eq!(ids(mri, "rows"), ["ds002"], "{q}: {v}");
        // groups limited in number
        let (_, v) = search(&app, "/g", "*:*", "&group_field=modality&limit=2").await;
        assert_eq!(v["groups"].as_array().unwrap().len(), 2, "{q}: {v}");
        // drilldown: one value, or any of two
        let (_, v) = search(
            &app,
            "/g",
            "*:*",
            &format!("&drilldown={}", enc(r#"["modality","MRI"]"#)),
        )
        .await;
        assert_eq!(v["total_rows"], 2, "{q}: {v}");
        let (_, v) = search(
            &app,
            "/g",
            "*:*",
            &format!("&drilldown={}", enc(r#"["modality","MRI","EEG"]"#)),
        )
        .await;
        assert_eq!(v["total_rows"], 3, "{q}: {v}");
        // ranges and counts, summed over the shards
        let (_, v) = search(
            &app,
            "/g",
            "*:*",
            &format!(
                "&limit=0&counts={}&ranges={}",
                enc("[\"modality\"]"),
                enc(r#"{"subjects": {"small": "[0 TO 15]", "mid": "[16 TO 16]", "large": "{16 TO *]"}}"#)
            ),
        )
        .await;
        assert_eq!(
            v["ranges"],
            json!({"subjects": {"small": 1, "mid": 2, "large": 1}}),
            "{q}: {v}"
        );
        assert_eq!(v["counts"]["modality"]["MRI"], 2, "{q}: {v}");
        // malformed ranges
        for bad in [
            r#"["x"]"#,
            r#"{"subjects": {"small": 3}}"#,
            r#"{"subjects": {"small": "memory"}}"#,
            r#"{"subjects": ["x"]}"#,
        ] {
            let (s, v) = search(&app, "/g", "*:*", &format!("&ranges={}", enc(bad))).await;
            assert_eq!(s, 400, "{q}: {bad}: {v}");
        }
        // Nouveau: ranges as objects, counts limited by top_n
        let (s, v) = call(
            &app,
            "POST",
            "/g/_design/s/_nouveau/ds",
            Some(json!({"q": "*:*", "counts": ["modality"], "top_n": 1,
                        "ranges": {"subjects": [{"label": "few", "min": 0, "max": 16, "max_inclusive": false},
                                                {"label": "16+", "min": 16}]}})),
        )
        .await;
        assert_eq!(s, 200, "{q}: {v}");
        assert_eq!(v["counts"], json!({"modality": {"MRI": 2}}), "{q}: {v}");
        // top_n limits ranges too (Lucene's top children)
        assert_eq!(v["ranges"], json!({"subjects": {"16+": 3}}), "{q}: {v}");
        let (_, v) = call(
            &app,
            "POST",
            "/g/_design/s/_nouveau/ds",
            Some(json!({"q": "*:*", "ranges": {"subjects": [{"label": "few", "min": 0, "max": 16, "max_inclusive": false},
                                                            {"label": "16+", "min": 16}, {"label": "none", "min": 100}]}})),
        )
        .await;
        assert_eq!(v["ranges"], json!({"subjects": {"16+": 3, "few": 1}}), "{q}: {v}");
        for bad in [
            json!({"subjects": [1]}),
            json!({"subjects": [{"min": 1}]}),
            json!({"subjects": {"x": "[0 TO 1]"}}),
        ] {
            let (s, v) = call(
                &app,
                "POST",
                "/g/_design/s/_nouveau/ds",
                Some(json!({"q": "*:*", "ranges": bad})),
            )
            .await;
            assert_eq!(s, 400, "{q}: {bad}: {v}");
        }
    }
}

/// A Mango text index answers each selector with the documents a scan finds: every
/// operator is turned into a query that finds at least the matches (which are then checked
/// against the selector).
#[tokio::test]
async fn text_index_finds_what_a_scan_finds() {
    let app = router(Couch::in_memory());
    let docs = json!([
        {"_id": "a", "name": "Alice", "age": 31, "score": 1.5, "ok": true, "tags": ["x", "y"], "pet": {"kind": "cat", "age": 3}, "nums": [1, 2, 3], "note": null, "code": "42"},
        {"_id": "b", "name": "Bob", "age": 25, "score": 2.25, "ok": false, "tags": ["y"], "pet": {"kind": "dog", "age": 5}, "nums": [4], "code": "x&&y"},
        {"_id": "c", "name": "Carol", "age": 40, "score": -1.0, "ok": true, "tags": [], "pet": null, "nums": [], "items": [{"k": 1}, {"k": 2}]},
        {"_id": "d", "name": "Dave", "age": 25, "tags": ["x"], "items": [{"k": 2}], "deep": {"a": {"b": "c"}}},
        {"_id": "e", "name": "Eve", "score": 3.0, "ok": false, "nums": [1, 3], "code": "007", "matrix": [[1, 2], [3, 4]]}
    ]);
    for db in ["/ti", "/scan"] {
        call(&app, "PUT", db, None).await;
        call(
            &app,
            "POST",
            &format!("{db}/_bulk_docs"),
            Some(json!({"docs": docs.clone()})),
        )
        .await;
    }
    let (s, v) = call(&app, "POST", "/ti/_index", Some(json!({"type": "text", "index": {}}))).await;
    assert_eq!(s, 200, "{v}");
    let ids = |v: &Value| -> Vec<String> {
        let mut l: Vec<String> = v["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["_id"].as_str().unwrap().to_string())
            .collect();
        l.sort();
        l
    };
    let selectors = [
        json!({"name": "Alice"}),
        json!({"age": 25}),
        json!({"score": 2.25}),
        json!({"ok": true}),
        json!({"note": null}),
        json!({"code": "42"}),
        json!({"code": "x&&y"}),
        json!({"pet": {"kind": "cat", "age": 3}}),
        json!({"pet.kind": "dog"}),
        json!({"deep.a.b": "c"}),
        json!({"tags": ["x", "y"]}),
        json!({"nums.0": 4}),
        json!({"age": {"$ne": 25}}),
        json!({"age": {"$gt": 25, "$lte": 40}}),
        json!({"score": {"$lt": 2}}),
        json!({"score": {"$gte": 2.25}}),
        json!({"name": {"$gt": "Bob"}}),
        json!({"age": {"$in": [31, 40]}}),
        json!({"age": {"$nin": [25]}}),
        json!({"items": {"$in": [{"k": 2}]}}),
        json!({"tags": {"$all": ["x", "y"]}}),
        json!({"tags": {"$all": [["x", "y"]]}}),
        json!({"tags": {"$size": 1}}),
        json!({"items": {"$elemMatch": {"k": {"$gt": 1}}}}),
        json!({"nums": {"$allMatch": {"$gt": 0}}}),
        json!({"name": {"$beginsWith": "Ca"}}),
        json!({"name": {"$regex": "^[AB]"}}),
        json!({"age": {"$mod": [5, 0]}}),
        json!({"ok": {"$type": "boolean"}}),
        json!({"score": {"$exists": false}}),
        json!({"pet": {"$exists": true}}),
        json!({"pet": {"$gt": {"a": 1}}}),
        json!({"$or": [{"name": "Alice"}, {"age": 40}]}),
        json!({"name": {"$not": {"$eq": "Bob"}}}),
        json!({"$and": [{"ok": false}, {"score": {"$gt": 2}}]}),
        json!({"matrix": [[1, 2], [3, 4]]}),
    ];
    for sel in &selectors {
        let body = json!({"selector": sel, "limit": 100});
        let (s1, v1) = call(&app, "POST", "/ti/_find", Some(body.clone())).await;
        let (s2, v2) = call(&app, "POST", "/scan/_find", Some(body)).await;
        assert_eq!((s1, s2), (200, 200), "{sel}: {v1} {v2}");
        assert_eq!(ids(&v1), ids(&v2), "{sel}: {v1}");
    }
    // negations, as CouchDB's text indexes have them: of documents that have the field
    for (sel, want) in [
        (json!({"$nor": [{"name": "Alice"}, {"age": 25}]}), vec!["c"]),
        (json!({"$not": {"ok": true}}), vec!["b", "e"]),
        (json!({"score": {"$not": {"$gt": 2}}}), vec!["a", "c"]),
    ] {
        let (s, v) = call(&app, "POST", "/ti/_find", Some(json!({"selector": sel, "limit": 100}))).await;
        assert_eq!(s, 200, "{sel}: {v}");
        assert_eq!(ids(&v), want, "{sel}: {v}");
    }
    // $text searches every string for its value as a phrase; operators in it are words
    for (text, want) in [
        ("Alice", 1),
        ("x&&y", 1),
        ("cat", 1),
        ("nobody", 0),
        ("Alice || Bob", 0),
        ("analog Alice", 0),
    ] {
        let (s, v) = call(&app, "POST", "/ti/_find", Some(json!({"selector": {"$text": text}}))).await;
        assert_eq!(s, 200, "{text}: {v}");
        assert_eq!(v["docs"].as_array().unwrap().len(), want, "{text}: {v}");
    }
    // sorted on a field of the index
    let (s, v) = call(
        &app,
        "POST",
        "/ti/_find",
        Some(
            json!({"selector": {"age": {"$gt": 0}}, "sort": [{"age:number": "desc"}], "use_index": v_ddoc(&app).await}),
        ),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let ages: Vec<i64> = v["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["age"].as_i64().unwrap())
        .collect();
    assert_eq!(ages, [40, 31, 25, 25]);
    // an operator a text index cannot answer
    let (s, _) = call(
        &app,
        "POST",
        "/ti/_find",
        Some(json!({"selector": {"pet": {"$keyMapMatch": {"$eq": "kind"}}}, "use_index": v_ddoc(&app).await})),
    )
    .await;
    assert!(s == 400 || s == 200, "{s}");
}

/// The design document of the text index of /ti.
async fn v_ddoc(app: &axum::Router) -> String {
    let (_, v) = call(app, "GET", "/ti/_index", None).await;
    v["indexes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "text")
        .map(|i| i["ddoc"].as_str().unwrap().to_string())
        .unwrap()
}

/// Each malformed parameter of `_search` and `_nouveau` is refused with a reason; the
/// index's size and info, the analyzers by GET, and the methods each endpoint takes.
#[tokio::test]
async fn search_parameters_refused_and_info() {
    let app = setup("/db").await;
    for (extra, status) in [
        ("q=*:*&limit=201", 400),
        ("q=*:*&limit=-1", 400),
        ("q=*:*&limit=x", 400),
        ("q=*:*&include_docs=maybe", 400),
        ("q=*:*&stale=no", 400),
        ("q=*:*&counts=3", 400),
        ("q=*:*&counts=%5B3%5D", 400),
        ("q=*:*&drilldown=%5B3%5D", 400),
        ("q=*:*&group_field=modality&group_limit=0", 400),
        ("q=*:*&group_field=modality&group_limit=201", 400),
        ("q=*:*&sort=%7B", 400),
        ("q=*:*&partition=p", 400),
        ("q=*:*&include_docs=true&limit=1", 200),
        ("q=*:*&stale=ok", 200),
        ("limit=1", 400),
    ] {
        let (s, v) = call(&app, "GET", &format!("/db/_design/s/_search/ds?{extra}"), None).await;
        assert_eq!(s, status, "{extra}: {v}");
    }
    let (s, v) = call(&app, "POST", "/db/_design/s/_search/ds", Some(json!({"q": 3}))).await;
    assert_eq!(s, 400, "{v}");
    let (s, v) = call(
        &app,
        "POST",
        "/db/_design/s/_search/ds",
        Some(json!({"query": "*:*", "include_docs": "true", "limit": 2})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert!(v["rows"][0]["doc"].is_object());
    assert_eq!(
        call(&app, "PUT", "/db/_design/s/_search/ds", Some(json!({}))).await.0,
        405
    );
    for (body, status) in [
        (json!({}), 400),
        (json!({"q": "*:*", "limit": 0}), 400),
        (json!({"q": "*:*", "limit": "x"}), 400),
        (json!({"q": "*:*", "top_n": 0}), 400),
        (json!({"q": "*:*", "ranges": [1]}), 400),
        (json!({"q": "*:*", "update": "maybe"}), 400),
        (json!({"q": "*:*", "partition": "p"}), 400),
        // not built yet, and asked not to build: not found; built, then answered
        (json!({"q": "*:*", "update": false}), 404),
        (json!({"q": "*:*"}), 200),
        (
            json!({"q": "*:*", "locale": "de", "update": false, "bookmark": ""}),
            200,
        ),
    ] {
        let (s, v) = call(&app, "POST", "/db/_design/s/_nouveau/ds", Some(body.clone())).await;
        assert_eq!(s, status, "{body}: {v}");
    }
    // size and info
    let (s, v) = call(&app, "GET", "/db/_design/s/_search_disk_size/ds", None).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["search_index"]["disk_size"].is_u64(), "{v}");
    assert_eq!(
        call(&app, "POST", "/db/_design/s/_search_info/ds", Some(json!({})))
            .await
            .0,
        405
    );
    assert_eq!(
        call(&app, "GET", "/db/_design/s/_search_info/nonesuch", None).await.0,
        404
    );
    call(
        &app,
        "PUT",
        "/db/_design/v",
        Some(json!({"views": {"v": {"map": "function(d) { emit(d._id, null); }"}}})),
    )
    .await;
    let (s, v) = call(&app, "GET", "/db/_index_info?type=view,search,nouveau", None).await;
    assert_eq!(s, 200, "{v}");
    assert!(v.to_string().contains("_design/v"), "{v}");
    // POST takes the parameters in a body (CouchDB main); PUT is refused
    assert_eq!(call(&app, "POST", "/db/_index_info", Some(json!({}))).await.0, 200);
    assert_eq!(call(&app, "PUT", "/db/_index_info", Some(json!({}))).await.0, 405);
    assert_eq!(call(&app, "GET", "/db/_search_cleanup", None).await.0, 405);
    // analyzers by GET; refused forms
    let (s, v) = call(
        &app,
        "GET",
        "/_search_analyze?analyzer=standard&text=Hello%20World",
        None,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["tokens"], json!(["hello", "world"]));
    assert_eq!(
        call(&app, "GET", "/_nouveau_analyze?analyzer=standard&text=x", None)
            .await
            .0,
        405
    );
    assert_eq!(
        call(&app, "POST", "/_search_analyze", Some(json!({"analyzer": "standard"})))
            .await
            .0,
        400
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/_search_analyze",
            Some(json!({"analyzer": "standard", "text": 3}))
        )
        .await
        .0,
        400
    );
    // a view's search: refused methods and parameters
    assert_eq!(
        call(&app, "PUT", "/db/_design/v/_view/v/_search?q=x", None).await.0,
        405
    );
    assert_eq!(
        call(&app, "GET", "/db/_design/v/_view/v/_search?q=*:*&limit=x", None)
            .await
            .0,
        400
    );
    let (s, v) = call(
        &app,
        "GET",
        "/db/_design/v/_view/v/_search?q=*:*&include_docs=true&limit=2",
        None,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert!(v["rows"][0]["doc"].is_object(), "{v}");
}

/// Making text indexes: malformed definitions refused, the same one again "exists",
/// another added to the same design document, a non-query design document refused; sorts
/// and skips through a text index.
#[tokio::test]
async fn text_index_definitions() {
    let app = setup("/db").await;
    for (def, why) in [
        (json!({"type": "text", "index": 3}), "not an object"),
        (json!({"type": "text"}), "missing index"),
        (
            json!({"type": "text", "index": {"default_analyzer": 3}}),
            "default_analyzer",
        ),
        (json!({"type": "text", "index": {"default_field": 3}}), "default_field"),
        (json!({"type": "text", "index": {"fields": 3}}), "fields"),
        (
            json!({"type": "text", "index": {"fields": [{"name": "x", "type": "date"}]}}),
            "a field type",
        ),
        (
            json!({"type": "text", "index": {"index_array_lengths": "yes"}}),
            "index_array_lengths",
        ),
        (json!({"type": "text", "index": {"selector": 3}}), "selector"),
    ] {
        let (s, v) = call(&app, "POST", "/db/_index", Some(def.clone())).await;
        assert_eq!(s, 400, "{why}: {def}: {v}");
    }
    let def = json!({"type": "text", "ddoc": "t", "name": "a",
                     "index": {"fields": [{"name": "name", "type": "string"}], "default_field": false, "default_analyzer": "keyword"}});
    let (s, v) = call(&app, "POST", "/db/_index", Some(def.clone())).await;
    assert_eq!((s, v["result"].as_str()), (200, Some("created")), "{v}");
    let (s, v) = call(&app, "POST", "/db/_index", Some(def)).await;
    assert_eq!((s, v["result"].as_str()), (200, Some("exists")), "{v}");
    // another index in the same design document
    let (s, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"type": "text", "ddoc": "t", "name": "b", "index": {"fields": [{"name": "subjects", "type": "number"}],
                    "default_field": {"enabled": true, "analyzer": "english"}}})),
    )
    .await;
    assert_eq!((s, v["result"].as_str()), (200, Some("created")), "{v}");
    let (_, d) = call(&app, "GET", "/db/_design/t", None).await;
    assert_eq!(d["indexes"].as_object().unwrap().len(), 2, "{d}");
    // a design document that is not a query one
    let (s, v) = call(
        &app,
        "POST",
        "/db/_index",
        Some(json!({"type": "text", "ddoc": "s", "index": {}})),
    )
    .await;
    assert_eq!(s, 400, "{v}");
    // sorted on a number, with a skip; a sort the index cannot do
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(
            json!({"selector": {"subjects": {"$gt": 0}}, "sort": [{"subjects:number": "asc"}], "skip": 1, "limit": 2,
                    "use_index": ["t", "b"], "fields": ["_id", "subjects"]}),
        ),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["docs"],
        json!([{"_id": "ds001", "subjects": 16}, {"_id": "ds004", "subjects": 16}])
    );
    let (s, v) = call(
        &app,
        "POST",
        "/db/_find",
        Some(json!({"selector": {"subjects": {"$gt": 0}}, "sort": [{"nonesuch:number": "asc"}], "use_index": ["t", "b"]})),
    )
    .await;
    assert!(s == 400 || s == 200, "{v}");
}
