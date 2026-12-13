//! `/{db}/_aggregate`: the stages beyond the first step (lookups, buckets, windows, ...),
//! named pipelines, explain, and `$search`.

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use lounge_http::{router, Couch};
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

async fn setup() -> axum::Router {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/studies", None).await;
    call(&app, "PUT", "/people", None).await;
    let studies = json!({"docs": [
        {"_id": "s1", "title": "Balloon analog risk task", "lab": "poldrack", "subjects": 16, "year": 2012, "date": "2012-03-04", "tags": ["risk", "fmri"]},
        {"_id": "s2", "title": "Working memory in children", "lab": "kahana", "subjects": 30, "year": 2018, "date": "2018-07-01", "tags": ["memory"]},
        {"_id": "s3", "title": "Rhyme judgment", "lab": "poldrack", "subjects": 13, "year": 2015, "date": "2015-01-20", "tags": ["language", "fmri"]},
        {"_id": "s4", "title": "Memory and reward", "lab": "kahana", "subjects": 52, "year": 2021, "date": "2021-11-30", "tags": ["memory", "reward"]},
        {"_id": "s5", "title": "Resting state", "lab": "smith", "subjects": null, "year": 2021, "date": "2021-05-05", "tags": []}
    ]});
    call(&app, "POST", "/studies/_bulk_docs", Some(studies)).await;
    let people = json!({"docs": [
        {"_id": "poldrack", "name": "Russell Poldrack", "mentor": null},
        {"_id": "kahana", "name": "Michael Kahana", "mentor": "poldrack"},
        {"_id": "student", "name": "A Student", "mentor": "kahana"}
    ]});
    call(&app, "POST", "/people/_bulk_docs", Some(people)).await;
    app
}

async fn agg(app: &axum::Router, pipeline: Value) -> Value {
    let (s, v) = call(app, "POST", "/studies/_aggregate", Some(json!({"pipeline": pipeline}))).await;
    assert_eq!(s, 200, "{v}");
    v["docs"].clone()
}

#[tokio::test]
async fn lookups_and_unions() {
    let app = setup().await;
    // equality join on another database
    let d = agg(
        &app,
        json!([
            {"$match": {"_id": "s2"}},
            {"$lookup": {"from": "people", "localField": "lab", "foreignField": "_id", "as": "pi"}},
            {"$project": {"_id": 1, "pi_name": {"$first": "$pi.name"}}}
        ]),
    )
    .await;
    assert_eq!(d, json!([{"_id": "s2", "pi_name": "Michael Kahana"}]));
    // let and a pipeline with $expr
    let d = agg(
        &app,
        json!([
            {"$match": {"lab": "poldrack"}},
            {"$lookup": {"from": "people", "let": {"lab": "$lab"},
                         "pipeline": [{"$match": {"$expr": {"$eq": ["$mentor", "$$lab"]}}}, {"$project": {"name": 1, "_id": 0}}],
                         "as": "mentees"}},
            {"$project": {"_id": 1, "mentees": 1}},
            {"$sort": {"_id": 1}}
        ]),
    )
    .await;
    assert_eq!(d[0], json!({"_id": "s1", "mentees": [{"name": "Michael Kahana"}]}));
    // a chain of mentors
    let d = agg(
        &app,
        json!([
            {"$match": {"_id": "s2"}},
            {"$graphLookup": {"from": "people", "startWith": "$lab", "connectFromField": "mentor",
                              "connectToField": "_id", "as": "lineage", "depthField": "depth"}},
            {"$project": {"lineage": {"$map": {"input": "$lineage", "in": {"id": "$$this._id", "d": "$$this.depth"}}}}}
        ]),
    )
    .await;
    assert_eq!(
        d[0]["lineage"],
        json!([{"id": "kahana", "d": 0}, {"id": "poldrack", "d": 1}])
    );
    let d = agg(
        &app,
        json!([{"$unionWith": {"coll": "people", "pipeline": [{"$match": {"mentor": null}}]}}, {"$count": "n"}]),
    )
    .await;
    assert_eq!(d, json!([{"n": 6}]));
}

#[tokio::test]
async fn buckets_windows_and_more() {
    let app = setup().await;
    let d = agg(
        &app,
        json!([
            {"$bucket": {"groupBy": "$subjects", "boundaries": [0, 20, 40], "default": "other",
                         "output": {"n": {"$sum": 1}, "ids": {"$push": "$_id"}}}}
        ]),
    )
    .await;
    assert_eq!(
        d,
        json!([
            {"_id": 0, "n": 2, "ids": ["s1", "s3"]},
            {"_id": 20, "n": 1, "ids": ["s2"]},
            {"_id": "other", "n": 2, "ids": ["s4", "s5"]}
        ])
    );
    let d = agg(
        &app,
        json!([{"$match": {"subjects": {"$gt": 0}}}, {"$bucketAuto": {"groupBy": "$subjects", "buckets": 2}}]),
    )
    .await;
    assert_eq!(d.as_array().unwrap().len(), 2);
    assert_eq!(d[0]["count"], 2);
    // a running total and ranks per lab
    let d = agg(
        &app,
        json!([
            {"$match": {"subjects": {"$gt": 0}}},
            {"$setWindowFields": {"partitionBy": "$lab", "sortBy": {"year": 1},
                "output": {"running": {"$sum": "$subjects", "window": {"documents": ["unbounded", "current"]}},
                           "rank": {"$rank": {}}, "prev": {"$shift": {"output": "$_id", "by": -1, "default": null}}}}},
            {"$project": {"lab": 1, "running": 1, "rank": 1, "prev": 1}},
            {"$sort": {"lab": 1, "rank": 1}}
        ]),
    )
    .await;
    assert_eq!(
        d[0],
        json!({"_id": "s2", "lab": "kahana", "running": 30, "rank": 1, "prev": null})
    );
    assert_eq!(
        d[1],
        json!({"_id": "s4", "lab": "kahana", "running": 82, "rank": 2, "prev": "s2"})
    );
    // accumulators: percentiles, standard deviation, top
    let d = agg(
        &app,
        json!([
            {"$match": {"subjects": {"$gt": 0}}},
            {"$group": {"_id": null, "median": {"$median": {"input": "$subjects", "method": "approximate"}},
                        "p": {"$percentile": {"input": "$subjects", "p": [0.25, 1.0], "method": "approximate"}},
                        "biggest": {"$top": {"sortBy": {"subjects": -1}, "output": "$_id"}},
                        "two": {"$bottomN": {"n": 2, "sortBy": {"subjects": -1}, "output": "$_id"}},
                        "labs": {"$addToSet": "$lab"}}}
        ]),
    )
    .await;
    assert_eq!(d[0]["median"], 16.0);
    assert_eq!(d[0]["p"], json!([13.0, 52.0]));
    assert_eq!(d[0]["biggest"], "s4");
    assert_eq!(d[0]["two"], json!(["s3", "s1"]));
    // dates, $replaceWith, $redact, $fill, $documents
    let d = agg(
        &app,
        json!([
            {"$match": {"_id": "s1"}},
            {"$replaceWith": {"id": "$_id", "month": {"$month": "$date"}, "later": {"$dateAdd": {"startDate": "$date", "unit": "day", "amount": 30}}}}
        ]),
    )
    .await;
    assert_eq!(
        d,
        json!([{"id": "s1", "month": 3, "later": "2012-04-03T00:00:00.000Z"}])
    );
    let d = agg(
        &app,
        json!([
            {"$documents": [{"t": 1, "v": 10}, {"t": 2, "v": null}, {"t": 3, "v": 30}]},
            {"$fill": {"sortBy": {"t": 1}, "output": {"v": {"method": "linear"}}}}
        ]),
    )
    .await;
    assert_eq!(d[1]["v"], 20.0);
    let d = agg(
        &app,
        json!([
            {"$documents": [{"level": "open", "a": {"level": "secret", "x": 1}, "b": {"level": "open", "y": 2}}]},
            {"$redact": {"$cond": [{"$eq": ["$level", "secret"]}, "$$PRUNE", "$$DESCEND"]}}
        ]),
    )
    .await;
    assert_eq!(d, json!([{"level": "open", "b": {"level": "open", "y": 2}}]));
    // $sort then $limit keeps only the best
    let d = agg(
        &app,
        json!([{"$sort": {"subjects": -1}}, {"$limit": 2}, {"$project": {"_id": 1}}]),
    )
    .await;
    assert_eq!(d, json!([{"_id": "s4"}, {"_id": "s2"}]));
    let d = agg(&app, json!([{"$sample": {"size": 3}}, {"$count": "n"}])).await;
    assert_eq!(d, json!([{"n": 3}]));
}

#[tokio::test]
async fn named_and_explained() {
    let app = setup().await;
    let (s, _) = call(
        &app,
        "PUT",
        "/studies/_design/reports",
        Some(json!({"aggregations": {"by_lab": {
            "pipeline": [{"$match": {"$expr": {"$gte": ["$year", "$$since"]}}}, {"$sortByCount": "$lab"}],
            "vars": {"since": 2000}
        }}})),
    )
    .await;
    assert_eq!(s, 201);
    let (s, v) = call(&app, "GET", "/studies/_design/reports/_aggregate/by_lab", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"][0]["count"], 2);
    let (_, v) = call(
        &app,
        "POST",
        "/studies/_design/reports/_aggregate/by_lab",
        Some(json!({"vars": {"since": 2020}})),
    )
    .await;
    assert_eq!(
        v["docs"],
        json!([{"_id": "kahana", "count": 1}, {"_id": "smith", "count": 1}])
    );
    let (s, _) = call(&app, "GET", "/studies/_design/reports/_aggregate/missing", None).await;
    assert_eq!(s, 404);
    // explain: the _find plan and the fields read
    let (s, v) = call(
        &app,
        "POST",
        "/studies/_aggregate/_explain",
        Some(json!({"pipeline": [{"$match": {"lab": "kahana"}}, {"$match": {"year": {"$gt": 2000}}}, {"$group": {"_id": "$lab", "n": {"$sum": "$subjects"}}}]})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["input"], "_find");
    assert_eq!(
        v["selector"],
        json!({"$and": [{"lab": "kahana"}, {"year": {"$gt": 2000}}]})
    );
    assert_eq!(v["fields_read"], json!(["_id", "lab", "subjects"]));
    assert_eq!(v["stages"], json!(["$group"]));
}

#[tokio::test]
async fn search_stages() {
    let app = setup().await;
    let (s, _) = call(
        &app,
        "PUT",
        "/studies/_design/s",
        Some(json!({"indexes": {"t": {"index": "function(d) { index('default', d.title); index('title', d.title, {store: true}); index('lab', d.lab, {facet: true}); if (typeof d.subjects === 'number') index('subjects', d.subjects); }"}}})),
    )
    .await;
    assert_eq!(s, 201);
    let d = agg(
        &app,
        json!([
            {"$search": {"index": "s/t", "text": {"query": "memory", "path": {"wildcard": "*"}}}},
            {"$project": {"_id": 1, "score": {"$meta": "searchScore"}}}
        ]),
    )
    .await;
    let ids: Vec<&str> = d
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["_id"].as_str().unwrap())
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(sorted, ["s2", "s4"]);
    assert!(d[0]["score"].as_f64().unwrap() > 0.0);
    // `field:*` on numbers (an empty prefix: any value), and its [* TO *]
    for q in ["subjects:*", "subjects:[*%20TO%20*]"] {
        let (_, v) = call(&app, "GET", &format!("/studies/_design/s/_search/t?q={q}"), None).await;
        assert_eq!(v["total_rows"], 4, "{q}: {v}");
    }
    // a $limit after (through $skip and $project) fetches only the hits it uses: the same
    // documents as the whole list, cut
    let all = agg(
        &app,
        json!([{"$search": {"index": "s/t", "sort": {"subjects": 1}, "exists": {"path": "subjects"}}}, {"$project": {"_id": 1}}]),
    )
    .await;
    assert_eq!(all, json!([{"_id": "s3"}, {"_id": "s1"}, {"_id": "s2"}, {"_id": "s4"}]));
    let cut = agg(
        &app,
        json!([
            {"$search": {"index": "s/t", "sort": {"subjects": 1}, "exists": {"path": "subjects"}}},
            {"$skip": 1}, {"$project": {"_id": 1}}, {"$limit": 2}
        ]),
    )
    .await;
    assert_eq!(cut, json!([{"_id": "s1"}, {"_id": "s2"}]));
    // a $match in between needs every hit
    let m = agg(
        &app,
        json!([
            {"$search": {"index": "s/t", "sort": {"subjects": 1}, "exists": {"path": "subjects"}}},
            {"$match": {"lab": "kahana"}}, {"$limit": 1}, {"$project": {"_id": 1}}
        ]),
    )
    .await;
    assert_eq!(m, json!([{"_id": "s2"}]));
    let d = agg(
        &app,
        json!([
            {"$search": {"index": "t", "compound": {
                "must": [{"range": {"path": "subjects", "gte": 14}}],
                "mustNot": [{"equals": {"path": "lab", "value": "kahana"}}]}}},
            {"$project": {"_id": 1}}
        ]),
    )
    .await;
    assert_eq!(d, json!([{"_id": "s1"}]));
    let d = agg(
        &app,
        json!([{"$searchMeta": {"index": "s/t", "facet": {
            "operator": {"range": {"path": "subjects", "gte": 0}},
            "facets": {"labs": {"type": "string", "path": "lab"},
                       "size": {"type": "number", "path": "subjects", "boundaries": [0, 20, 100]}}}}}]),
    )
    .await;
    assert_eq!(d[0]["count"]["total"], 4);
    assert_eq!(
        d[0]["facet"]["labs"]["buckets"][0],
        json!({"_id": "kahana", "count": 2})
    );
    assert_eq!(
        d[0]["facet"]["size"]["buckets"],
        json!([{"_id": 0, "count": 2}, {"_id": 20, "count": 2}])
    );
    // a Mango text index, by document fields
    call(
        &app,
        "POST",
        "/studies/_index",
        Some(json!({"type": "text", "ddoc": "mt", "name": "all", "index": {}})),
    )
    .await;
    let d = agg(
        &app,
        json!([
            {"$search": {"index": "mt/all", "compound": {"must": [{"equals": {"path": "lab", "value": "poldrack"}}, {"range": {"path": "year", "gt": 2013}}]}}},
            {"$project": {"_id": 1}}
        ]),
    )
    .await;
    assert_eq!(d, json!([{"_id": "s3"}]));
}

#[tokio::test]
async fn view_search() {
    let app = setup().await;
    call(
        &app,
        "PUT",
        "/studies/_design/v",
        Some(json!({"views": {"titles": {"map": "function(d) { if (d.title) emit([d.lab, d.year], {title: d.title, n: d.subjects}); }"}}})),
    )
    .await;
    let (s, v) = call(&app, "GET", "/studies/_design/v/_view/titles/_search?q=memory", None).await;
    assert_eq!(s, 200, "{v}");
    let mut ids: Vec<&str> = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, ["s2", "s4"]);
    assert_eq!(v["rows"][0]["key"][0], "kahana");
    // by key items and value fields
    let (_, v) = call(
        &app,
        "GET",
        "/studies/_design/v/_view/titles/_search?q=key.0:poldrack%20AND%20value.n:[14%20TO%20*]",
        None,
    )
    .await;
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
    assert_eq!(v["rows"][0]["value"]["title"], "Balloon analog risk task");
    // prefixes and wildcards are lowercased, as the analyzer does to the text
    for q in [
        "value.title:ballo*",
        "value.title:Ballo*",
        "value.title:BAL*",
        "value.title:B?lloon",
        "Ballo*",
    ] {
        let (s, v) = call(
            &app,
            "GET",
            &format!("/studies/_design/v/_view/titles/_search?q={q}"),
            None,
        )
        .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["total_rows"], 1, "{q}: {v}");
    }
    // $text in a view's _find
    let (s, v) = call(
        &app,
        "POST",
        "/studies/_design/v/_view/titles/_find",
        Some(json!({"selector": {"$text": "memory", "key": {"$gte": ["kahana", 2020]}}})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
    assert_eq!(v["rows"][0]["id"], "s4");
    // a view's rows in a pipeline
    let d = agg(
        &app,
        json!([
            {"$search": {"view": "v/titles", "text": {"query": "fmri risk rhyme", "path": "value.title"}}},
            {"$group": {"_id": {"$arrayElemAt": ["$key", 0]}, "n": {"$sum": 1}}}
        ]),
    )
    .await;
    assert_eq!(d, json!([{"_id": "poldrack", "n": 2}]));
    // only the key read from the index, or the value too: the same groups
    let search =
        json!({"$search": {"view": "v/titles", "text": {"query": "fmri risk rhyme memory", "path": "value.title"}}});
    let group = json!({"$group": {"_id": {"$arrayElemAt": ["$key", 0]}, "n": {"$sum": 1}, "y": {"$max": {"$arrayElemAt": ["$key", 1]}}}});
    let sort = json!({"$sort": {"_id": 1}});
    let keys_only = agg(&app, json!([search, group, sort])).await;
    let with_value = agg(
        &app,
        json!([search, {"$addFields": {"t": "$value.title"}}, group, sort]),
    )
    .await;
    assert_eq!(keys_only, with_value);
    assert!(!keys_only.as_array().unwrap().is_empty());
    // a value read by a later stage is there
    let titles = agg(&app, json!([search, {"$project": {"_id": 0, "t": "$value.title"}}])).await;
    assert!(
        titles.as_array().unwrap().iter().all(|d| d["t"].is_string()),
        "{titles}"
    );
    // $search then $count: the search's count, as counting the hits gives
    let counted = agg(&app, json!([search, {"$count": "n"}])).await;
    let by_hits = agg(
        &app,
        json!([search, {"$group": {"_id": null, "n": {"$sum": 1}}}, {"$project": {"_id": 0}}]),
    )
    .await;
    assert_eq!(counted, by_hits);
    let none = agg(
        &app,
        json!([{"$search": {"view": "v/titles", "text": {"query": "zzzqqq", "path": "value.title"}}}, {"$count": "n"}]),
    )
    .await;
    assert_eq!(none, json!([]));
    let then = agg(&app, json!([search, {"$count": "n"}, {"$project": {"m": "$n"}}])).await;
    assert_eq!(then[0]["m"], counted[0]["n"]);
    // edits follow
    let (_, s3) = call(&app, "GET", "/studies/s3", None).await;
    let mut s3 = s3;
    s3["title"] = json!("Memory for rhymes");
    call(&app, "PUT", "/studies/s3", Some(s3)).await;
    let (_, v) = call(&app, "GET", "/studies/_design/v/_view/titles/_search?q=memory", None).await;
    assert_eq!(v["total_rows"], 3);
}

#[tokio::test]
async fn whole_documents_stream() {
    let app = setup().await;
    call(&app, "PUT", "/big", None).await;
    let docs: Vec<Value> = (0..300)
        .map(|i| json!({"_id": format!("d{i:03}"), "g": i % 3, "blob": "x".repeat(20_000)}))
        .collect();
    call(&app, "POST", "/big/_bulk_docs", Some(json!({"docs": docs}))).await;
    let (s, _) = call(
        &app,
        "PUT",
        "/_node/_local/_config/aggregate/max_memory",
        Some(json!("1000000")),
    )
    .await;
    assert_eq!(s, 200);
    // $$ROOT reads whole documents (6 MB); the $project (with a variable) shrinks each one as
    // it is read
    let body = json!({
        "pipeline": [
            {"$project": {"g": 1, "n": {"$add": [{"$size": {"$objectToArray": "$$ROOT"}}, "$$extra"]}}},
            {"$match": {"$expr": {"$gte": ["$n", 4]}}},
            {"$group": {"_id": "$g", "docs": {"$sum": 1}, "n": {"$max": "$n"}}},
            {"$sort": {"_id": 1}}
        ],
        "vars": {"extra": 1}
    });
    let (s, v) = call(&app, "POST", "/big/_aggregate", Some(body)).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        v["docs"],
        json!([{"_id": 0, "docs": 100, "n": 5}, {"_id": 1, "docs": 100, "n": 5}, {"_id": 2, "docs": 100, "n": 5}])
    );
    // whole documents kept: too much
    let body = json!({"pipeline": [
        {"$addFields": {"n": {"$size": {"$objectToArray": "$$ROOT"}}}},
        {"$group": {"_id": "$g", "all": {"$push": "$$ROOT"}}}
    ]});
    let (s, v) = call(&app, "POST", "/big/_aggregate", Some(body)).await;
    assert_eq!(s, 413, "{v}");
    assert_eq!(v["error"], "aggregate_too_large");
}

#[tokio::test]
async fn view_text_many_and_quoted_ids() {
    let app = setup().await;
    call(&app, "PUT", "/rows", None).await;
    // 1,200 documents (more ids than go into one query) and ids that need escaping
    let mut docs: Vec<Value> = (0..1200)
        .map(|i| json!({"_id": format!("r{i:04}"), "n": i, "word": if i % 2 == 0 { "even" } else { "odd" }}))
        .collect();
    docs.push(json!({"_id": "q\"uote", "n": 5000, "word": "even"}));
    docs.push(json!({"_id": "back\\slash", "n": 5001, "word": "even"}));
    call(&app, "POST", "/rows/_bulk_docs", Some(json!({"docs": docs}))).await;
    call(
        &app,
        "PUT",
        "/rows/_design/v",
        Some(json!({"views": {"w": {"map": "function(d) { emit(d.n, d.word); }"}}})),
    )
    .await;
    let find = |sel: Value| {
        let app = app.clone();
        async move {
            let (s, v) = call(
                &app,
                "POST",
                "/rows/_design/v/_view/w/_find",
                Some(json!({"selector": sel, "limit": 5000})),
            )
            .await;
            assert_eq!(s, 200, "{v}");
            v["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        }
    };
    // every row: the whole search, then the rows kept
    let all = find(json!({"$text": "value:even"})).await;
    assert_eq!(all.len(), 602);
    // a few rows: their ids added to the query, quotes and backslashes escaped
    let few = find(json!({"$text": "value:even", "key": {"$gte": 1190}})).await;
    assert_eq!(
        few,
        ["r1190", "r1192", "r1194", "r1196", "r1198", "q\"uote", "back\\slash"]
    );
    let none = find(json!({"$text": "value:odd", "key": {"$gte": 5000}})).await;
    assert!(none.is_empty());
}

/// Each expression on one document, with MongoDB's answer.
#[tokio::test]
async fn expression_operators() {
    let app = setup().await;
    let doc = json!({"a": 5, "b": -2.5, "s": "  Hello World  ", "w": "café", "arr": [3, 1, 2],
        "t": [true, 1, "x"], "f": [true, false], "o": {"x": 1, "y": {"z": 2}}, "n": null,
        "d": "2024-03-05T14:07:09.123Z", "dot.ted": 7});
    let cases: Vec<(Value, Value)> = vec![
        // fields, literals, variables
        (json!({"$literal": "$a"}), json!("$a")),
        (json!({"$getField": "dot.ted"}), json!(7)),
        (json!({"$getField": {"field": "x", "input": "$o"}}), json!(1)),
        (
            json!({"$setField": {"field": "q", "input": "$o", "value": 9}}),
            json!({"x": 1, "y": {"z": 2}, "q": 9}),
        ),
        (
            json!({"$unsetField": {"field": "x", "input": "$o"}}),
            json!({"y": {"z": 2}}),
        ),
        (
            json!({"$let": {"vars": {"k": 3}, "in": {"$multiply": ["$$k", "$a"]}}}),
            json!(15),
        ),
        (
            json!({"$map": {"input": "$arr", "as": "v", "in": {"$add": ["$$v", 1]}}}),
            json!([4, 2, 3]),
        ),
        (
            json!({"$filter": {"input": "$arr", "cond": {"$gt": ["$$this", 1]}}}),
            json!([3, 2]),
        ),
        (
            json!({"$filter": {"input": "$arr", "cond": {"$gt": ["$$this", 0]}, "limit": 2}}),
            json!([3, 1]),
        ),
        (
            json!({"$reduce": {"input": "$arr", "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}),
            json!(6),
        ),
        // arithmetic
        (json!({"$add": ["$a", 1, 2.5]}), json!(8.5)),
        (json!({"$subtract": ["$a", 7]}), json!(-2)),
        (json!({"$multiply": [2, 3, 4]}), json!(24)),
        (json!({"$divide": [7, 2]}), json!(3.5)),
        (json!({"$mod": [17, 5]}), json!(2)),
        (json!({"$pow": [2, 10]}), json!(1024)),
        (json!({"$log": [100, 10]}), json!(2.0)),
        (json!({"$abs": "$b"}), json!(2.5)),
        (json!({"$floor": "$b"}), json!(-3)),
        (json!({"$ceil": "$b"}), json!(-2)),
        (json!({"$sqrt": 16}), json!(4.0)),
        (json!({"$exp": 0}), json!(1.0)),
        (json!({"$ln": 1}), json!(0.0)),
        (json!({"$round": [5.4567, 2]}), json!(5.46)),
        (json!({"$trunc": [-3.7, 0]}), json!(-3)),
        (json!({"$add": ["$n", 1]}), json!(null)),
        // strings
        (json!({"$concat": ["a", "-", "b"]}), json!("a-b")),
        (json!({"$concat": ["a", "$n"]}), json!(null)),
        (json!({"$toLower": "ABc"}), json!("abc")),
        (json!({"$toUpper": "abC"}), json!("ABC")),
        (json!({"$trim": {"input": "$s"}}), json!("Hello World")),
        (json!({"$ltrim": {"input": "$s"}}), json!("Hello World  ")),
        (json!({"$rtrim": {"input": "$s"}}), json!("  Hello World")),
        (json!({"$trim": {"input": "xxhixx", "chars": "x"}}), json!("hi")),
        (json!({"$substrCP": ["$w", 2, 2]}), json!("fé")),
        (json!({"$substrBytes": ["abcdef", 1, 3]}), json!("bcd")),
        (json!({"$substr": ["abcdef", 2, 2]}), json!("cd")),
        (json!({"$strLenCP": "$w"}), json!(4)),
        (json!({"$strLenBytes": "$w"}), json!(5)),
        (json!({"$strcasecmp": ["abc", "ABD"]}), json!(-1)),
        (json!({"$indexOfCP": ["café au lait", "au"]}), json!(5)),
        (json!({"$indexOfBytes": ["café au lait", "au"]}), json!(6)),
        (json!({"$indexOfCP": ["abc", "z"]}), json!(-1)),
        (json!({"$indexOfCP": ["abcabc", "b", 2]}), json!(4)),
        (json!({"$indexOfCP": ["abcabc", "b", 2, 4]}), json!(-1)),
        (json!({"$indexOfCP": ["abc", "", 1]}), json!(1)),
        (json!({"$indexOfBytes": ["café café", "é", 5]}), json!(9)),
        (json!({"$indexOfBytes": ["café", "é", 0, 4]}), json!(-1)),
        (json!({"$split": ["a,b,c", ","]}), json!(["a", "b", "c"])),
        (
            json!({"$replaceOne": {"input": "aXbXc", "find": "X", "replacement": "-"}}),
            json!("a-bXc"),
        ),
        (
            json!({"$replaceAll": {"input": "aXbXc", "find": "X", "replacement": "-"}}),
            json!("a-b-c"),
        ),
        (
            json!({"$regexMatch": {"input": "Hello", "regex": "^h", "options": "i"}}),
            json!(true),
        ),
        (
            json!({"$regexFind": {"input": "a1b22", "regex": "[0-9]+"}}),
            json!({"match": "1", "idx": 1, "captures": []}),
        ),
        (
            json!({"$size": {"$regexFindAll": {"input": "a1b22c333", "regex": "[0-9]+"}}}),
            json!(3),
        ),
        // types and conversions
        (json!({"$toString": 42}), json!("42")),
        (json!({"$toInt": "12"}), json!(12)),
        (json!({"$toInt": 3.9}), json!(3)),
        (json!({"$toLong": "7"}), json!(7)),
        (json!({"$toDouble": "2.5"}), json!(2.5)),
        (json!({"$toDecimal": 1}), json!(1.0)),
        (json!({"$toBool": 0}), json!(false)),
        (json!({"$toBool": "x"}), json!(true)),
        (
            json!({"$convert": {"input": "abc", "to": "int", "onError": -1}}),
            json!(-1),
        ),
        (json!({"$convert": {"input": "$n", "to": "int", "onNull": 0}}), json!(0)),
        (json!({"$isNumber": "$a"}), json!(true)),
        (json!({"$isNumber": "5"}), json!(false)),
        (json!({"$isArray": "$arr"}), json!(true)),
        (json!({"$type": "$o"}), json!("object")),
        (json!({"$type": "$arr"}), json!("array")),
        (json!({"$type": "$s"}), json!("string")),
        (json!({"$type": "$n"}), json!("null")),
        (json!({"$type": "$missing"}), json!("missing")),
        // arrays
        (json!({"$size": "$arr"}), json!(3)),
        (json!({"$arrayElemAt": ["$arr", -1]}), json!(2)),
        (json!({"$first": "$arr"}), json!(3)),
        (json!({"$last": "$arr"}), json!(2)),
        (json!({"$firstN": {"input": "$arr", "n": 2}}), json!([3, 1])),
        (json!({"$lastN": {"input": "$arr", "n": 2}}), json!([1, 2])),
        (json!({"$maxN": {"input": "$arr", "n": 2}}), json!([3, 2])),
        (json!({"$minN": {"input": "$arr", "n": 2}}), json!([1, 2])),
        (json!({"$slice": ["$arr", 1, 5]}), json!([1, 2])),
        (json!({"$slice": ["$arr", -2]}), json!([1, 2])),
        (json!({"$reverseArray": "$arr"}), json!([2, 1, 3])),
        (json!({"$sortArray": {"input": "$arr", "sortBy": -1}}), json!([3, 2, 1])),
        (
            json!({"$sortArray": {"input": [{"k": 2}, {"k": 1}], "sortBy": {"k": 1}}}),
            json!([{"k": 1}, {"k": 2}]),
        ),
        (json!({"$range": [0, 10, 3]}), json!([0, 3, 6, 9])),
        (json!({"$indexOfArray": ["$arr", 2]}), json!(2)),
        (json!({"$concatArrays": ["$arr", [4]]}), json!([3, 1, 2, 4])),
        (
            json!({"$zip": {"inputs": [[1, 2], ["a", "b"]]}}),
            json!([[1, "a"], [2, "b"]]),
        ),
        (
            json!({"$zip": {"inputs": [[1, 2, 3], ["a"]], "useLongestLength": true, "defaults": [0, "z"]}}),
            json!([[1, "a"], [2, "z"], [3, "z"]]),
        ),
        (
            json!({"$arrayToObject": [[["k", 1], ["j", 2]]]}),
            json!({"k": 1, "j": 2}),
        ),
        (json!({"$arrayToObject": [[{"k": "k", "v": 1}]]}), json!({"k": 1})),
        (
            json!({"$objectToArray": "$o"}),
            json!([{"k": "x", "v": 1}, {"k": "y", "v": {"z": 2}}]),
        ),
        (
            json!({"$mergeObjects": ["$o", {"x": 5}]}),
            json!({"x": 5, "y": {"z": 2}}),
        ),
        (json!({"$in": [2, "$arr"]}), json!(true)),
        // sets
        (json!({"$setUnion": [[1, 2], [2, 3]]}), json!([1, 2, 3])),
        (json!({"$setIntersection": [[1, 2, 3], [2, 3, 4]]}), json!([2, 3])),
        (json!({"$setDifference": [[1, 2, 3], [2]]}), json!([1, 3])),
        (json!({"$setEquals": [[1, 2], [2, 1, 1]]}), json!(true)),
        (json!({"$setIsSubset": [[1], [1, 2]]}), json!(true)),
        (json!({"$allElementsTrue": ["$t"]}), json!(true)),
        (json!({"$allElementsTrue": ["$f"]}), json!(false)),
        (json!({"$anyElementTrue": ["$f"]}), json!(true)),
        // comparison and logic
        (json!({"$eq": ["$a", 5]}), json!(true)),
        (json!({"$ne": ["$a", 5]}), json!(false)),
        (json!({"$gt": ["$a", 4]}), json!(true)),
        (json!({"$gte": ["$a", 5]}), json!(true)),
        (json!({"$lt": ["$a", 5]}), json!(false)),
        (json!({"$lte": ["$a", 5]}), json!(true)),
        (json!({"$cmp": ["b", "a"]}), json!(1)),
        (json!({"$and": [true, "$a"]}), json!(true)),
        (json!({"$or": [false, 0]}), json!(false)),
        (json!({"$not": ["$n"]}), json!(true)),
        (json!({"$cond": [{"$gt": ["$a", 3]}, "big", "small"]}), json!("big")),
        (json!({"$cond": {"if": false, "then": 1, "else": 2}}), json!(2)),
        (
            json!({"$switch": {"branches": [{"case": {"$lt": ["$a", 0]}, "then": "neg"}, {"case": {"$gt": ["$a", 0]}, "then": "pos"}], "default": "zero"}}),
            json!("pos"),
        ),
        (
            json!({"$switch": {"branches": [{"case": false, "then": 1}], "default": "none"}}),
            json!("none"),
        ),
        (json!({"$ifNull": ["$n", "$missing", "fallback"]}), json!("fallback")),
        // dates (ISO strings or milliseconds), in UTC
        (json!({"$year": "$d"}), json!(2024)),
        (json!({"$month": "$d"}), json!(3)),
        (json!({"$dayOfMonth": "$d"}), json!(5)),
        (json!({"$hour": "$d"}), json!(14)),
        (json!({"$minute": "$d"}), json!(7)),
        (json!({"$second": "$d"}), json!(9)),
        (json!({"$millisecond": "$d"}), json!(123)),
        (json!({"$dayOfWeek": "$d"}), json!(3)),
        (json!({"$isoDayOfWeek": "$d"}), json!(2)),
        (json!({"$dayOfYear": "$d"}), json!(65)),
        (json!({"$year": 0}), json!(1970)),
        (
            json!({"$dateToString": {"date": "$d", "format": "%Y-%m-%d %H:%M:%S"}}),
            json!("2024-03-05 14:07:09"),
        ),
        (
            json!({"$dateDiff": {"startDate": "2024-03-01T00:00:00Z", "endDate": "$d", "unit": "day"}}),
            json!(4),
        ),
        (
            json!({"$dateDiff": {"startDate": "2023-12-31T00:00:00Z", "endDate": "2024-01-01T00:00:00Z", "unit": "year"}}),
            json!(1),
        ),
        (
            json!({"$dateToString": {"date": {"$dateAdd": {"startDate": "$d", "unit": "month", "amount": 1}}, "format": "%Y-%m-%d"}}),
            json!("2024-04-05"),
        ),
        (
            json!({"$dateToString": {"date": {"$dateSubtract": {"startDate": "$d", "unit": "hour", "amount": 15}}, "format": "%Y-%m-%dT%H"}}),
            json!("2024-03-04T23"),
        ),
        (
            json!({"$dateToString": {"date": {"$dateFromString": {"dateString": "2020-02-29T12:00:00Z"}}, "format": "%j"}}),
            json!("060"),
        ),
        (json!({"$year": {"$toDate": 1_700_000_000_000i64}}), json!(2023)),
        // numbers of an array
        (json!({"$sum": "$arr"}), json!(6)),
        (json!({"$avg": "$arr"}), json!(2.0)),
        (json!({"$min": "$arr"}), json!(1)),
        (json!({"$max": "$arr"}), json!(3)),
        (json!({"$sum": [1, 2, "x"]}), json!(3)),
        (json!({"$stdDevPop": [[2, 4, 4, 4, 5, 5, 7, 9]]}), json!(2.0)),
        (json!({"$median": {"input": "$arr", "method": "approximate"}}), json!(2)),
        (
            json!({"$percentile": {"input": [1, 2, 3, 4], "p": [0.5, 1.0], "method": "approximate"}}),
            json!([2.0, 4.0]),
        ),
    ];
    let mut wrong = Vec::new();
    for (expr, want) in &cases {
        let body = json!({"pipeline": [{"$documents": [doc.clone()]}, {"$project": {"_id": 0, "r": expr}}]});
        let (s, v) = call(&app, "POST", "/studies/_aggregate", Some(body)).await;
        let got = if s == 200 {
            v["docs"][0]["r"].clone()
        } else {
            json!({"status": s, "error": v})
        };
        let same = match (got.as_f64(), want.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => &got == want,
        };
        if !same {
            wrong.push(format!("{expr} -> {got}, want {want}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} wrong:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

/// A pipeline over literal documents: its documents, or the error's status and reason.
async fn docs_of(app: &axum::Router, docs: Value, stages: Value) -> Result<Value, (u16, String)> {
    let mut pipeline = vec![json!({"$documents": docs})];
    pipeline.extend(stages.as_array().unwrap().iter().cloned());
    let (s, v) = call(app, "POST", "/studies/_aggregate", Some(json!({"pipeline": pipeline}))).await;
    if s == 200 {
        Ok(v["docs"].clone())
    } else {
        Err((s, v["reason"].as_str().unwrap_or_default().to_string()))
    }
}

#[tokio::test]
async fn stage_forms_and_errors() {
    let app = setup().await;
    let d = json!([
        {"_id": 1, "g": "a", "x": 1, "tags": ["p", "q"], "o": {"k": 1, "j": 2}},
        {"_id": 2, "g": "a", "x": null, "tags": [], "o": {"k": 3}},
        {"_id": 3, "g": "b", "x": 4, "tags": "solo"},
        {"_id": 4, "g": "b", "tags": null}
    ]);
    let ok = |r: Result<Value, (u16, String)>| r.unwrap_or_else(|e| panic!("{e:?}"));
    // $project: exclusion, _id alone dropped, a computed _id, mixed is an error
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$project": {"tags": 0, "o.j": 0}}, {"$limit": 1}]),
    )
    .await);
    assert_eq!(r, json!([{"_id": 1, "g": "a", "x": 1, "o": {"k": 1}}]));
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$project": {"_id": 0}}, {"$limit": 1}, {"$project": {"g": 1, "_id": 0}}]),
    )
    .await);
    assert_eq!(r, json!([{"g": "a"}]));
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$project": {"_id": {"$concat": ["$g", "!"]}, "x": 1}}, {"$limit": 1}]),
    )
    .await);
    assert_eq!(r, json!([{"_id": "a!", "x": 1}]));
    let e = docs_of(&app, d.clone(), json!([{"$project": {"x": 1, "g": 0}}]))
        .await
        .unwrap_err();
    assert_eq!(e.0, 400, "{e:?}");
    // $unset (a field or a list), $replaceRoot, $replaceWith
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$unset": "tags"}, {"$unset": ["o", "x"]}, {"$limit": 2}]),
    )
    .await);
    assert_eq!(r, json!([{"_id": 1, "g": "a"}, {"_id": 2, "g": "a"}]));
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$limit": 2}, {"$replaceRoot": {"newRoot": "$o"}}]),
    )
    .await);
    assert_eq!(r, json!([{"k": 1, "j": 2}, {"k": 3}]));
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$limit": 1}, {"$replaceWith": {"$mergeObjects": ["$o", {"id": "$_id"}]}}]),
    )
    .await);
    assert_eq!(r, json!([{"k": 1, "j": 2, "id": 1}]));
    let e = docs_of(&app, d.clone(), json!([{"$replaceRoot": {"newRoot": "$o"}}]))
        .await
        .unwrap_err();
    assert!(e.1.contains("new root must be an object"), "{e:?}");
    assert_eq!(
        docs_of(&app, d.clone(), json!([{"$replaceRoot": {}}]))
            .await
            .unwrap_err()
            .0,
        400
    );
    // $unwind's object form: indexes, and null, empty and missing arrays kept
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$unwind": {"path": "$tags", "includeArrayIndex": "i", "preserveNullAndEmptyArrays": true}}, {"$project": {"tags": 1, "i": 1}}]),
    )
    .await);
    assert_eq!(
        r,
        json!([
            {"_id": 1, "tags": "p", "i": 0}, {"_id": 1, "tags": "q", "i": 1}, {"_id": 2, "i": null},
            {"_id": 3, "tags": "solo", "i": null}, {"_id": 4, "tags": null, "i": null}
        ])
    );
    let r = ok(docs_of(&app, d.clone(), json!([{"$unwind": "$tags"}, {"$count": "n"}])).await);
    assert_eq!(r, json!([{"n": 3}]));
    assert_eq!(
        docs_of(&app, d.clone(), json!([{"$unwind": 5}])).await.unwrap_err().0,
        400
    );
    // $bucket: a default, outputs, and its errors
    let r = ok(docs_of(
        &app,
        d.clone(),
        json!([{"$bucket": {"groupBy": "$x", "boundaries": [0, 2, 10], "default": "other", "output": {"ids": {"$push": "$_id"}}}}]),
    )
    .await);
    assert_eq!(
        r,
        json!([{"_id": 0, "ids": [1]}, {"_id": 2, "ids": [3]}, {"_id": "other", "ids": [2, 4]}])
    );
    let e = docs_of(
        &app,
        d.clone(),
        json!([{"$bucket": {"groupBy": "$x", "boundaries": [0, 2]}}]),
    )
    .await
    .unwrap_err();
    assert!(e.1.contains("no default"), "{e:?}");
    assert!(docs_of(
        &app,
        d.clone(),
        json!([{"$bucket": {"groupBy": "$x", "boundaries": [2, 1]}}])
    )
    .await
    .unwrap_err()
    .1
    .contains("ascend"));
    assert!(docs_of(
        &app,
        d.clone(),
        json!([{"$bucket": {"groupBy": "$x", "boundaries": [2]}}])
    )
    .await
    .unwrap_err()
    .1
    .contains("two"));
    // $bucketAuto with an output
    let r = ok(docs_of(
        &app,
        json!([{"v": 1}, {"v": 2}, {"v": 3}, {"v": 4}]),
        json!([{"$bucketAuto": {"groupBy": "$v", "buckets": 2, "output": {"s": {"$sum": "$v"}}}}]),
    )
    .await);
    assert_eq!(
        r,
        json!([{"_id": {"min": 1, "max": 3}, "s": 3}, {"_id": {"min": 3, "max": 4}, "s": 7}])
    );
    // $redact into arrays of objects
    let r = ok(docs_of(
        &app,
        json!([{"_id": 1, "lvl": 1, "parts": [{"lvl": 1, "a": 1}, {"lvl": 3, "a": 2}, 5]}]),
        json!([{"$redact": {"$cond": [{"$lte": [{"$ifNull": ["$lvl", 0]}, 2]}, "$$DESCEND", "$$PRUNE"]}}]),
    )
    .await);
    assert_eq!(r, json!([{"_id": 1, "lvl": 1, "parts": [{"lvl": 1, "a": 1}, 5]}]));
    assert!(docs_of(&app, d.clone(), json!([{"$redact": "x"}]))
        .await
        .unwrap_err()
        .1
        .contains("$$DESCEND"));
    // $setWindowFields: windows of documents and of a range, ranks, carried values, plain
    // accumulators over a partition
    let w = json!([{"t": 1, "v": 10}, {"t": 2, "v": null}, {"t": 4, "v": 30}, {"t": 4, "v": 40}, {"t": 9, "v": 50}]);
    let r = ok(docs_of(
        &app,
        w.clone(),
        json!([{"$setWindowFields": {"sortBy": {"t": 1}, "output": {
            "near": {"$sum": "$v", "window": {"range": [-2, 0]}},
            "prev": {"$sum": "$v", "window": {"documents": [-1, "current"]}},
            "rest": {"$count": {}, "window": {"documents": ["current", "unbounded"]}},
            "dense": {"$denseRank": {}},
            "rank": {"$rank": {}},
            "carried": {"$locf": "$v"},
            "all": {"$max": "$v"}
        }}}, {"$project": {"_id": 0, "t": 1, "near": 1, "prev": 1, "rest": 1, "dense": 1, "rank": 1, "carried": 1, "all": 1}}]),
    )
    .await);
    assert_eq!(
        r,
        json!([
            {"t": 1, "near": 10, "prev": 10, "rest": 5, "dense": 1, "rank": 1, "carried": 10, "all": 50},
            {"t": 2, "near": 10, "prev": 10, "rest": 4, "dense": 2, "rank": 2, "carried": 10, "all": 50},
            {"t": 4, "near": 70, "prev": 30, "rest": 3, "dense": 3, "rank": 3, "carried": 30, "all": 50},
            {"t": 4, "near": 70, "prev": 70, "rest": 2, "dense": 3, "rank": 3, "carried": 40, "all": 50},
            {"t": 9, "near": 50, "prev": 90, "rest": 1, "dense": 4, "rank": 5, "carried": 50, "all": 50}
        ])
    );
    let e = docs_of(
        &app,
        w.clone(),
        json!([{"$setWindowFields": {"output": {"s": {"$sum": "$v", "window": {"range": [0, 1]}}}}}]),
    )
    .await;
    assert!(e.unwrap_err().1.contains("sortBy"));
    assert!(docs_of(
        &app,
        w.clone(),
        json!([{"$setWindowFields": {"sortBy": 1, "output": {}}}])
    )
    .await
    .is_err());
    // $fill: a value, and locf per partition
    let r = ok(docs_of(
        &app,
        json!([{"g": 1, "v": 1, "s": null}, {"g": 1, "v": null}, {"g": 2, "v": null}]),
        json!([{"$fill": {"partitionBy": "$g", "sortBy": {"g": 1}, "output": {"v": {"method": "locf"}, "s": {"value": "none"}}}},
               {"$project": {"_id": 0, "g": 1, "v": 1, "s": 1}}]),
    )
    .await);
    assert_eq!(
        r,
        json!([{"g": 1, "v": 1, "s": "none"}, {"g": 1, "v": 1, "s": "none"}, {"g": 2, "v": null, "s": "none"}])
    );
    assert!(docs_of(&app, d.clone(), json!([{"$fill": {"output": {"v": {}}}}]))
        .await
        .is_err());
    // $facet needs pipelines; $sample keeps a sample; unknown stages and shapes are errors
    assert!(docs_of(&app, d.clone(), json!([{"$facet": {"a": 1}}]))
        .await
        .unwrap_err()
        .1
        .contains("pipeline"));
    let r = ok(docs_of(&app, d.clone(), json!([{"$sample": {"size": 2}}, {"$count": "n"}])).await);
    assert_eq!(r, json!([{"n": 2}]));
    assert_eq!(
        docs_of(&app, d.clone(), json!([{"$nope": {}}])).await.unwrap_err().0,
        400
    );
    assert_eq!(
        docs_of(&app, d.clone(), json!([{"$limit": 1, "$skip": 1}]))
            .await
            .unwrap_err()
            .0,
        400
    );
    for bad in [json!([{"$out": "x"}]), json!([{"$merge": "x"}])] {
        assert_eq!(docs_of(&app, d.clone(), bad).await.unwrap_err().0, 400);
    }
    // $lookup's shapes
    assert!(
        docs_of(&app, d.clone(), json!([{"$lookup": {"from": "people", "as": "p"}}]))
            .await
            .is_err()
    );
    assert!(docs_of(
        &app,
        d.clone(),
        json!([{"$lookup": {"from": "people", "pipeline": 3, "as": "p"}}])
    )
    .await
    .is_err());
}

#[tokio::test]
async fn search_operator_forms() {
    let app = setup().await;
    call(
        &app,
        "PUT",
        "/studies/_design/s",
        Some(json!({"indexes": {"t": {
            "analyzer": {"name": "perfield", "default": "standard", "fields": {"lab": "keyword"}},
            "index": "function(d) { index('default', d.title); index('title', d.title); index('lab', d.lab); if (typeof d.subjects === 'number') index('subjects', d.subjects); }"
        }}})),
    )
    .await;
    let (s, v) = call(
        &app,
        "POST",
        "/studies/_index",
        Some(json!({"index": {}, "type": "text", "ddoc": "mt", "name": "all"})),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let ids = |r: Result<Value, (u16, String)>| -> Vec<String> {
        let mut v: Vec<String> = r
            .unwrap_or_else(|e| panic!("{e:?}"))
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["_id"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    };
    let run = |op: Value| {
        let app = app.clone();
        async move {
            let (s, v) = call(
                &app,
                "POST",
                "/studies/_aggregate",
                Some(json!({"pipeline": [{"$search": op}, {"$project": {"_id": 1}}]})),
            )
            .await;
            if s == 200 {
                Ok(v["docs"].clone())
            } else {
                Err((s, v["reason"].as_str().unwrap_or_default().to_string()))
            }
        }
    };
    let cases: Vec<(Value, Vec<&str>)> = vec![
        (
            json!({"index": "s/t", "text": {"path": ["title", "lab"], "query": "kahana"}}),
            vec!["s2", "s4"],
        ),
        (
            json!({"index": "s/t", "wildcard": {"path": "title", "query": "Mem*"}}),
            vec!["s2", "s4"],
        ),
        (
            json!({"index": "s/t", "regex": {"path": "title", "query": "rhym.*"}}),
            vec!["s3"],
        ),
        (
            json!({"index": "s/t", "phrase": {"path": "title", "query": "working memory"}}),
            vec!["s2"],
        ),
        (
            json!({"index": "s/t", "equals": {"path": "lab", "value": "smith"}}),
            vec!["s5"],
        ),
        (
            json!({"index": "s/t", "in": {"path": "lab", "value": ["smith", "kahana"]}}),
            vec!["s2", "s4", "s5"],
        ),
        (
            json!({"index": "s/t", "range": {"path": "subjects", "gt": 13, "lt": 30}}),
            vec!["s1"],
        ),
        (
            json!({"index": "s/t", "range": {"path": "subjects", "gte": 30}}),
            vec!["s2", "s4"],
        ),
        (
            json!({"index": "s/t", "queryString": {"query": "title:rhyme OR title:reward"}}),
            vec!["s3", "s4"],
        ),
        (
            json!({"index": "s/t", "lucene": "lab:poldrack AND subjects:[14 TO *]"}),
            vec!["s1"],
        ),
        (
            json!({"index": "s/t", "compound": {"should": [{"text": {"path": "title", "query": "rhyme"}}, {"text": {"path": "title", "query": "balloon"}}]}}),
            vec!["s1", "s3"],
        ),
        (
            json!({"index": "s/t", "compound": {"filter": [{"equals": {"path": "lab", "value": "poldrack"}}], "mustNot": [{"text": {"path": "title", "query": "rhyme"}}]}}),
            vec!["s1"],
        ),
        // a Mango text index: its fields named path:type
        (
            json!({"index": "mt/all", "text": {"path": "lab", "query": "kahana"}}),
            vec!["s2", "s4"],
        ),
        (
            json!({"index": "all", "range": {"path": "year", "gte": 2020}}),
            vec!["s4", "s5"],
        ),
        (
            json!({"index": "mt/all", "exists": {"path": "tags"}}),
            vec!["s1", "s2", "s3", "s4", "s5"],
        ),
        (
            json!({"index": "mt/all", "equals": {"path": "lab", "value": "smith"}}),
            vec!["s5"],
        ),
    ];
    for (op, want) in cases {
        assert_eq!(ids(run(op.clone()).await), want, "{op}");
    }
    for bad in [
        json!({"index": "s/t", "text": {"path": 5, "query": "x"}}),
        json!({"index": "s/t", "text": {"path": "title"}}),
        json!({"index": "s/t", "text": {"path": "title", "query": ""}}),
        json!({"index": "s/t", "equals": {"path": "lab", "value": {"a": 1}}}),
        json!({"index": "s/t", "in": {"path": "lab", "value": "smith"}}),
        json!({"index": "s/t", "text": 3}),
        json!({"index": "s/t", "nearby": {"path": "x"}}),
        json!({"index": "nope", "text": {"path": "title", "query": "x"}}),
    ] {
        let e = run(bad.clone()).await;
        assert!(matches!(e, Err((400 | 404, _))), "{bad}: {e:?}");
    }
}

/// Many hits (more than one thread's run) become documents in the search's order, on
/// documents and on a view's rows, with only the fields asked for and every one there.
#[tokio::test]
async fn many_hits_keep_their_order() {
    let app = router(Couch::in_memory());
    call(&app, "PUT", "/m", None).await;
    let n = 9_500usize;
    for batch in 0..5 {
        let docs: Vec<Value> = (batch * 1900..(batch + 1) * 1900)
            .map(|i| json!({"_id": format!("d{:05}", (i * 7919) % n), "w": "all", "n": (i * 7919) % n, "pad": "x".repeat(i % 50)}))
            .collect();
        call(&app, "POST", "/m/_bulk_docs", Some(json!({"docs": docs}))).await;
    }
    call(
        &app,
        "PUT",
        "/m/_design/s",
        Some(json!({
            "indexes": {"i": {"index": "function(d) { if (d.w) { index('default', d.w); index('n', d.n); } }"}},
            "views": {"v": {"map": "function(d) { if (d.w) emit([d.n % 7, d.n], {n: d.n, w: d.w}); }"}}
        })),
    )
    .await;
    let run = |p: Value| {
        let app = app.clone();
        async move {
            let (s, v) = call(&app, "POST", "/m/_aggregate", Some(json!({"pipeline": p}))).await;
            assert_eq!(s, 200, "{v}");
            v["docs"].as_array().unwrap().clone()
        }
    };
    // documents, sorted on a number, descending
    let d = run(json!([
        {"$search": {"index": "s/i", "text": {"query": "all", "path": "default"}, "sort": {"n": -1}}},
        {"$project": {"_id": 0, "n": 1}}
    ]))
    .await;
    let got: Vec<u64> = d.iter().map(|x| x["n"].as_u64().unwrap()).collect();
    assert_eq!(got, (0..n as u64).rev().collect::<Vec<_>>());
    // a view's rows, sorted on the second key item
    let d = run(json!([
        {"$search": {"view": "s/v", "text": {"query": "all", "path": "value.w"}, "sort": {"key.1": 1}}},
        {"$project": {"_id": 1, "k": "$key", "v": "$value.n"}}
    ]))
    .await;
    assert_eq!(d.len(), n);
    for (i, x) in d.iter().enumerate() {
        assert_eq!(x["k"], json!([i % 7, i]), "{x}");
        assert_eq!(x["v"], json!(i));
        assert_eq!(x["_id"], json!(format!("d{i:05}")));
    }
}

/// The edges of expression operators: null and missing inputs, other argument forms, and
/// misuses refused (400).
#[tokio::test]
async fn expression_edges() {
    let app = setup().await;
    let doc = json!({"a": 5, "s": "abc", "arr": [3, 1, 2], "o": {"x": 1}, "n": null, "b": true,
        "d": "2024-03-05T14:07:09.123Z", "e": "2024-03-01T00:00:00Z", "f": 2.5});
    let cases: Vec<(Value, Value)> = vec![
        (json!({"$getField": {"field": "x", "input": "$n"}}), json!(null)),
        (json!({"$getField": {"field": "a"}}), json!(5)),
        (json!({"$getField": {"field": {"$concat": ["", "s"]}}}), json!("abc")),
        (
            json!({"$setField": {"field": "q", "input": "$n", "value": 1}}),
            json!(null),
        ),
        (json!({"$unsetField": {"field": "q", "input": "$n"}}), json!(null)),
        (json!({"$add": ["$e", 86_400_000]}), json!("2024-03-02T00:00:00.000Z")),
        (json!({"$subtract": ["$d", "$e"]}), json!(396_429_123)),
        (json!({"$subtract": ["$e", 1000]}), json!("2024-02-29T23:59:59.000Z")),
        (json!({"$subtract": ["$s", "$e"]}), json!(null)),
        (json!({"$subtract": ["$n", 1]}), json!(null)),
        (json!({"$multiply": ["$n", 2]}), json!(null)),
        (json!({"$divide": ["$n", 2]}), json!(null)),
        (json!({"$mod": ["$n", 2]}), json!(null)),
        (json!({"$abs": "$n"}), json!(null)),
        (json!({"$ceil": 2.1}), json!(3.0)),
        (json!({"$floor": "$n"}), json!(null)),
        (json!({"$round": [2.567, 1]}), json!(2.6)),
        (json!({"$trunc": "$n"}), json!(null)),
        (json!({"$sqrt": "$n"}), json!(null)),
        (json!({"$pow": ["$n", 2]}), json!(null)),
        (json!({"$exp": "$n"}), json!(null)),
        (json!({"$ln": "$n"}), json!(null)),
        (json!({"$log10": "$n"}), json!(null)),
        (json!({"$strLenBytes": "é"}), json!(2)),
        (json!({"$strLenCP": "é"}), json!(1)),
        (json!({"$toUpper": "$n"}), json!("")),
        (json!({"$substrCP": ["héllo", 1, 3]}), json!("éll")),
        (json!({"$split": ["$n", ","]}), json!(null)),
        (json!({"$trim": {"input": "$n"}}), json!(null)),
        (json!({"$toInt": "$n"}), json!(null)),
        (json!({"$toDouble": true}), json!(1.0)),
        (json!({"$toString": "$n"}), json!(null)),
        (json!({"$toBool": "$n"}), json!(null)),
        (json!({"$convert": {"input": "7", "to": "long"}}), json!(7)),
        (json!({"$convert": {"input": "7.5", "to": "double"}}), json!(7.5)),
        (json!({"$convert": {"input": 1, "to": "bool"}}), json!(true)),
        (
            json!({"$convert": {"input": "x", "to": "int", "onError": -1}}),
            json!(-1),
        ),
        (json!({"$convert": {"input": "$n", "to": "int", "onNull": 0}}), json!(0)),
        (json!({"$type": "$b"}), json!("bool")),
        // every JSON integer is a 64-bit one here
        (json!({"$type": "$a"}), json!("long")),
        (json!({"$type": "$f"}), json!("double")),
        (json!({"$type": "$nothing"}), json!("missing")),
        (json!({"$type": ["$s"]}), json!("string")),
        (json!({"$isArray": ["$arr"]}), json!(true)),
        (json!({"$arrayElemAt": ["$n", 0]}), json!(null)),
        (json!({"$arrayElemAt": ["$arr", 9]}), json!(null)),
        (json!({"$first": "$n"}), json!(null)),
        (json!({"$last": "$arr"}), json!(2)),
        (json!({"$slice": ["$arr", -2]}), json!([1, 2])),
        (json!({"$slice": ["$arr", 1, 1]}), json!([1])),
        (json!({"$slice": ["$n", 1]}), json!(null)),
        (json!({"$range": [5, 0, -2]}), json!([5, 3, 1])),
        (json!({"$reverseArray": "$n"}), json!(null)),
        (json!({"$concatArrays": ["$arr", "$n"]}), json!(null)),
        (json!({"$indexOfArray": ["$n", 1]}), json!(null)),
        (json!({"$objectToArray": "$n"}), json!(null)),
        (json!({"$arrayToObject": [[{"k": "a", "v": 1}]]}), json!({"a": 1})),
        (json!({"$arrayToObject": "$n"}), json!(null)),
        (json!({"$zip": {"inputs": ["$arr", "$n"]}}), json!(null)),
        (
            json!({"$zip": {"inputs": [[1, 2], [3]], "useLongestLength": true, "defaults": [0, 9]}}),
            json!([[1, 3], [2, 9]]),
        ),
        (json!({"$setUnion": ["$arr", "$n"]}), json!(null)),
        (json!({"$setDifference": ["$arr", [1]]}), json!([3, 2])),
        (json!({"$setIsSubset": [[1], "$arr"]}), json!(true)),
        (json!({"$anyElementTrue": [[0, false]]}), json!(false)),
        (json!({"$allElementsTrue": [[1, true]]}), json!(true)),
        (json!({"$in": [1, "$arr"]}), json!(true)),
        (json!({"$cond": {"if": "$n", "then": 1, "else": 2}}), json!(2)),
        (
            json!({"$switch": {"branches": [{"case": false, "then": 1}], "default": 3}}),
            json!(3),
        ),
        (json!({"$ifNull": ["$n", "$nothing", 4]}), json!(4)),
        (json!({"$ifNull": ["$n", "$nothing"]}), json!(null)),
        (json!({"$year": "$n"}), json!(null)),
        (json!({"$week": "$e"}), json!(8)),
        (json!({"$isoWeek": "$e"}), json!(9)),
        (json!({"$isoWeek": "2021-01-03T00:00:00Z"}), json!(53)),
        (json!({"$isoWeekYear": "2021-01-03T00:00:00Z"}), json!(2020)),
        (json!({"$isoWeek": "2024-12-30T00:00:00Z"}), json!(1)),
        (json!({"$isoWeekYear": "2024-12-30T00:00:00Z"}), json!(2025)),
        (json!({"$setIntersection": ["$arr", "$nothing"]}), json!(null)),
        (json!({"$setDifference": ["$n", [1]]}), json!(null)),
        (
            json!({"$dateToString": {"date": "$e"}}),
            json!("2024-03-01T00:00:00.000Z"),
        ),
        (
            json!({"$dateToString": {"date": "$n", "onNull": "none"}}),
            json!("none"),
        ),
        (json!({"$dateToString": {"date": "$n"}}), json!(null)),
        (
            json!({"$dateFromString": {"dateString": "nonsense", "onError": "bad"}}),
            json!("bad"),
        ),
        (
            json!({"$dateFromString": {"dateString": "$n", "onNull": "nil"}}),
            json!("nil"),
        ),
        (
            json!({"$dateAdd": {"startDate": "$n", "unit": "day", "amount": 1}}),
            json!(null),
        ),
        (
            json!({"$dateToString": {"date": {"$dateAdd": {"startDate": "$e", "unit": "week", "amount": 1}}, "format": "%Y-%m-%d"}}),
            json!("2024-03-08"),
        ),
        (
            json!({"$dateToString": {"date": {"$dateAdd": {"startDate": "$e", "unit": "quarter", "amount": 1}}, "format": "%Y-%m-%d"}}),
            json!("2024-06-01"),
        ),
        (
            json!({"$dateDiff": {"startDate": "$e", "endDate": "$d", "unit": "day"}}),
            json!(4),
        ),
        (
            json!({"$dateDiff": {"startDate": "$e", "endDate": "2025-03-01T00:00:00Z", "unit": "quarter"}}),
            json!(4),
        ),
        (
            json!({"$dateDiff": {"startDate": "$e", "endDate": "2025-03-01T00:00:00Z", "unit": "month"}}),
            json!(12),
        ),
        (
            json!({"$dateDiff": {"startDate": "$n", "endDate": "$d", "unit": "day"}}),
            json!(null),
        ),
        (json!({"$meta": "searchScore"}), json!(null)),
    ];
    let errors: Vec<Value> = vec![
        json!({"$meta": "nonesuch"}),
        json!({"$meta": 3}),
        json!({"$getField": {"input": "$o"}}),
        json!({"$getField": 3}),
        json!({"$setField": {"field": "q", "input": 3, "value": 1}}),
        json!({"$add": ["$s", 1]}),
        json!({"$convert": {"input": 1, "to": "objectId"}}),
        json!({"$size": "$s"}),
        json!({"$slice": ["$arr"]}),
        json!({"$range": [0, 5, 0]}),
        json!({"$range": [0, 100_000_000]}),
        json!({"$concatArrays": ["$arr", 3]}),
        json!({"$arrayToObject": [[3]]}),
        json!({"$setUnion": ["$arr", 3]}),
        json!({"$setDifference": ["$arr"]}),
        json!({"$setIsSubset": [[1]]}),
        json!({"$setEquals": [[1], "$n"]}),
        json!({"$in": [1, 3]}),
        json!({"$cond": [true, 1]}),
        json!({"$switch": {"branches": 3}}),
        json!({"$switch": {"branches": [{"case": false, "then": 1}]}}),
        json!({"$ifNull": 3}),
        json!({"$dateFromString": {"dateString": "nonsense"}}),
        json!({"$dateAdd": {"startDate": "$e", "unit": "fortnight", "amount": 1}}),
        json!({"$dateDiff": {"startDate": "$e", "endDate": "$d", "unit": "fortnight"}}),
        json!({"$nonesuch": 1}),
    ];
    let mut wrong = Vec::new();
    for (expr, want) in &cases {
        let body = json!({"pipeline": [{"$documents": [doc.clone()]}, {"$project": {"_id": 0, "r": expr}}]});
        let (s, v) = call(&app, "POST", "/studies/_aggregate", Some(body)).await;
        let got = if s == 200 {
            v["docs"][0]["r"].clone()
        } else {
            json!({"status": s, "error": v})
        };
        let same = match (got.as_f64(), want.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => &got == want,
        };
        if !same {
            wrong.push(format!("{expr}: got {got}, want {want}"));
        }
    }
    for expr in &errors {
        let body = json!({"pipeline": [{"$documents": [doc.clone()]}, {"$project": {"_id": 0, "r": expr}}]});
        let (s, v) = call(&app, "POST", "/studies/_aggregate", Some(body)).await;
        if s != 400 {
            wrong.push(format!("{expr}: {s} {v}, want 400"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Accumulators of every kind, $dateToString's other codes, sort forms, and the ways a
/// pipeline is sent (GET, stored, with vars and statistics), refused and limited.
#[tokio::test]
async fn accumulators_and_requests() {
    let app = setup().await;
    let run = |p: Value| {
        let app = app.clone();
        async move {
            let (s, v) = call(&app, "POST", "/studies/_aggregate", Some(json!({"pipeline": p}))).await;
            (s, v)
        }
    };
    let (s, v) = run(json!([
        {"$sort": {"_id": 1}},
        {"$group": {"_id": "$lab",
            "first2": {"$firstN": {"input": "$_id", "n": 2}},
            "last1": {"$lastN": {"input": "$_id", "n": 1}},
            "max2": {"$maxN": {"input": "$subjects", "n": 2}},
            "min2": {"$minN": {"input": "$subjects", "n": 2}},
            "first": {"$first": "$nothing"},
            "last": {"$last": "$year"},
            "merged": {"$mergeObjects": {"$arrayToObject": [[["$_id", "$year"]]]}},
            "avg": {"$avg": "$nothing"},
            "top": {"$top": {"sortBy": {"year": -1}, "output": "$_id"}},
            "bottom2": {"$bottomN": {"sortBy": {"year": -1}, "output": "$_id", "n": 2}}}},
        {"$sort": {"_id": 1}}
    ]))
    .await;
    assert_eq!(s, 200, "{v}");
    let kahana = &v["docs"][0];
    assert_eq!(kahana["_id"], "kahana");
    assert_eq!(kahana["first2"], json!(["s2", "s4"]));
    assert_eq!(kahana["last1"], json!(["s4"]));
    assert_eq!(kahana["max2"], json!([52, 30]));
    assert_eq!(kahana["min2"], json!([30, 52]));
    assert_eq!(kahana["first"], Value::Null);
    assert_eq!(kahana["last"], 2021);
    assert_eq!(kahana["merged"], json!({"s2": 2018, "s4": 2021}));
    assert_eq!(kahana["avg"], Value::Null);
    assert_eq!(kahana["top"], "s4");
    assert_eq!(kahana["bottom2"], json!(["s2", "s4"]));
    // the null subjects of smith's study are left out of $maxN
    let smith = &v["docs"][2];
    assert_eq!(smith["max2"], json!([]));
    // refused accumulators
    for acc in [
        json!({"$topN": {"output": "$_id", "n": 1}}),
        json!({"$nonesuch": 1}),
        json!({"$firstN": {"input": "$_id"}}),
    ] {
        let (s, v) = run(json!([{"$group": {"_id": null, "x": acc}}])).await;
        assert_eq!(s, 400, "{acc}: {v}");
    }
    // $dateToString's other codes
    let (s, v) = run(json!([
        {"$match": {"_id": "s1"}},
        {"$project": {"_id": 0, "t": {"$dateToString": {"date": {"$toDate": "$date"}, "format": "%L|%w|%u|%z|%Z|%%|%q|%"}}}}
    ]))
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"][0]["t"], "000|1|7|+0000|0|%|%q|%");
    // sorts: by score (no search: none), and refused forms
    let (s, _) = run(json!([{"$sort": {"s": {"$meta": "searchScore"}}}])).await;
    assert_eq!(s, 200);
    for bad in [json!({"year": 2}), json!({}), json!({"year": "up"})] {
        let (s, v) = run(json!([{"$sort": bad}])).await;
        assert_eq!(s, 400, "{bad}: {v}");
    }
    // $percentile refused
    for p in [json!("x"), json!([1.5])] {
        let (s, v) = run(json!([{"$group": {"_id": null, "p": {"$percentile": {"input": "$year", "p": p, "method": "approximate"}}}}])).await;
        assert_eq!(s, 400, "{p}: {v}");
    }
    // a nested projection makes its objects; a $limit of 2.0; refused counts
    let (s, v) = run(json!([{"$sort": {"_id": 1}}, {"$limit": 2.0}, {"$project": {"_id": 0, "x.y.z": "$year"}}])).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"], json!([{"x": {"y": {"z": 2012}}}, {"x": {"y": {"z": 2018}}}]));
    for bad in [
        json!([{"$limit": "x"}]),
        json!([{"$skip": -1}]),
        json!([{"$match": 3}]),
        json!([{"$documents": 3}]),
    ] {
        let (s, v) = run(bad.clone()).await;
        assert_eq!(s, 400, "{bad}: {v}");
    }
    // GET with the pipeline in the query; a body without one; another method
    let q =
        percent_encoding::utf8_percent_encode(r#"[{"$count":"n"}]"#, percent_encoding::NON_ALPHANUMERIC).to_string();
    let (s, v) = call(
        &app,
        "GET",
        &format!("/studies/_aggregate?pipeline={q}&execution_stats=true"),
        None,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["docs"], json!([{"n": 5}]));
    assert!(v["execution_stats"].is_object(), "{v}");
    assert_eq!(call(&app, "POST", "/studies/_aggregate", Some(json!({}))).await.0, 400);
    assert_eq!(call(&app, "PUT", "/studies/_aggregate", Some(json!({}))).await.0, 405);
    // a stored pipeline, its vars replaced by the request's, by GET and POST
    call(
        &app,
        "PUT",
        "/studies/_design/a",
        Some(json!({"aggregations": {"since": {"pipeline": [{"$match": {"$expr": {"$gte": ["$year", "$$y"]}}}, {"$count": "n"}], "vars": {"y": 2000}}}})),
    )
    .await;
    let (_, v) = call(&app, "GET", "/studies/_design/a/_aggregate/since", None).await;
    assert_eq!(v["docs"], json!([{"n": 5}]));
    let vars = percent_encoding::utf8_percent_encode(r#"{"y":2020}"#, percent_encoding::NON_ALPHANUMERIC).to_string();
    let (_, v) = call(
        &app,
        "GET",
        &format!("/studies/_design/a/_aggregate/since?vars={vars}&execution_stats=true"),
        None,
    )
    .await;
    assert_eq!(v["docs"], json!([{"n": 2}]), "{v}");
    assert!(v["execution_stats"].is_object());
    let (_, v) = call(
        &app,
        "POST",
        "/studies/_design/a/_aggregate/since",
        Some(json!({"vars": {"y": 2016}})),
    )
    .await;
    assert_eq!(v["docs"], json!([{"n": 3}]), "{v}");
    assert_eq!(
        call(&app, "DELETE", "/studies/_design/a/_aggregate/since", None)
            .await
            .0,
        405
    );
    assert_eq!(
        call(&app, "GET", "/studies/_design/a/_aggregate/nonesuch", None)
            .await
            .0,
        404
    );
    // the response budget: refused when larger, unless asked with large=true
    call(
        &app,
        "PUT",
        "/_node/_local/_config/loungedb/max_inline_bytes",
        Some(json!("100")),
    )
    .await;
    let (s, v) = run(json!([{"$sort": {"_id": 1}}])).await;
    assert_eq!(s, 413, "{v}");
    let (s, _) = call(
        &app,
        "POST",
        "/studies/_aggregate?large=true",
        Some(json!({"pipeline": [{"$sort": {"_id": 1}}]})),
    )
    .await;
    assert_eq!(s, 200);
}

/// More `$search` forms: paths as lists and the wildcard, values of other types, a
/// compound of exclusions, sorts by score and typed fields, facets of numbers with a
/// default, and the forms refused.
#[tokio::test]
async fn search_forms_more() {
    let app = setup().await;
    call(
        &app,
        "PUT",
        "/studies/_design/s",
        Some(json!({"indexes": {"t": {
            "analyzer": {"name": "perfield", "default": "standard", "fields": {"lab": "keyword"}},
            "index": "function(d) { index('default', d.title); index('title', d.title, {store: true}); index('lab', d.lab, {facet: true}); if (typeof d.subjects === 'number') index('subjects', d.subjects, {facet: true}); index('open', d.year > 2015 ? 'true' : 'false'); }"
        }}})),
    )
    .await;
    let run = |stages: Value| {
        let app = app.clone();
        async move {
            let (s, v) = call(&app, "POST", "/studies/_aggregate", Some(json!({"pipeline": stages}))).await;
            if s == 200 {
                Ok(v["docs"].clone())
            } else {
                Err((s, v["reason"].as_str().unwrap_or_default().to_string()))
            }
        }
    };
    let ids = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|d| d["_id"].as_str().unwrap().to_string())
            .collect()
    };
    // the wildcard path (the default field); exclusions only; a boolean value
    let v = run(json!([{"$search": {"index": "s/t", "text": {"path": {"wildcard": "*"}, "query": "memory"}}}, {"$sort": {"_id": 1}}])).await.unwrap();
    assert_eq!(ids(&v), ["s2", "s4"]);
    let v = run(json!([{"$search": {"index": "s/t", "compound": {"mustNot": [{"equals": {"path": "lab", "value": "kahana"}}]}}}, {"$sort": {"_id": 1}}])).await.unwrap();
    assert_eq!(ids(&v), ["s1", "s3", "s5"]);
    let v =
        run(json!([{"$search": {"index": "s/t", "equals": {"path": "open", "value": true}}}, {"$sort": {"_id": 1}}]))
            .await
            .unwrap();
    assert_eq!(ids(&v), ["s2", "s4", "s5"]);
    let v = run(json!([{"$search": {"index": "s/t", "compound": {"filter": [{"range": {"path": "subjects", "gte": 16}}], "should": [{"text": {"path": "title", "query": "memory"}}]}}}, {"$sort": {"_id": 1}}])).await.unwrap();
    assert_eq!(ids(&v), ["s1", "s2", "s4"]);
    // sorts: a number descending, a string, the score
    let v = run(json!([{"$search": {"index": "s/t", "range": {"path": "subjects", "gt": 0}, "sort": {"subjects:number": -1}}}, {"$project": {"_id": 1}}])).await.unwrap();
    assert_eq!(ids(&v), ["s4", "s2", "s1", "s3"]);
    let v = run(json!([{"$search": {"index": "s/t", "range": {"path": "subjects", "gt": 0}, "sort": {"lab": 1, "score": {"$meta": "searchScore"}}}}, {"$project": {"_id": 1}}])).await.unwrap();
    assert_eq!(v.as_array().unwrap().len(), 4);
    // dotted fields after the search, made as objects
    let v = run(json!([{"$search": {"index": "s/t", "equals": {"path": "lab", "value": "smith"}}}, {"$project": {"_id": 0, "a.b": "$title"}}])).await.unwrap();
    assert_eq!(v, json!([{"a": {"b": "Resting state"}}]));
    // a facet of numbers with a default bucket, counted beside the strings
    let v = run(json!([{"$searchMeta": {"index": "s/t", "facet": {
        "facets": {"subj": {"type": "number", "path": "subjects", "boundaries": [0, 20, 40], "default": "other"},
                   "labs": {"type": "string", "path": "lab", "numBuckets": 1}}}}}]))
    .await
    .unwrap();
    let f = &v[0]["facet"];
    assert_eq!(
        f["subj"]["buckets"],
        json!([{"_id": 0, "count": 2}, {"_id": 20, "count": 1}, {"_id": "other", "count": 2}]),
        "{v}"
    );
    assert_eq!(f["labs"]["buckets"].as_array().unwrap().len(), 1, "{v}");
    // refused
    for bad in [
        json!([{"$search": {"index": "s/t", "text": {"path": 3, "query": "x"}}}]),
        json!([{"$search": {"index": "s/t", "text": {"path": "title", "query": [3]}}}]),
        json!([{"$search": {"index": "s/t", "text": {"path": "title", "query": "x"}, "sort": 3}}]),
        json!([{"$search": {"index": "s/t", "compound": 3}}]),
        json!([{"$search": 3}]),
        json!([{"$searchMeta": {"index": "s/t", "facet": {"facets": 3}}}]),
        json!([{"$searchMeta": {"index": "s/t", "facet": {"facets": {"a": 3}}}}]),
        json!([{"$searchMeta": {"index": "s/t", "facet": {"facets": {"a": {"type": "number", "path": "subjects"}}}}}]),
        json!([{"$searchMeta": {"index": "s/t", "facet": {"facets": {"a": {"type": "date", "path": "subjects"}}}}}]),
        json!([{"$search": {"index": "nonesuch/x", "text": {"path": "title", "query": "x"}}}]),
    ] {
        let r = run(bad.clone()).await;
        assert!(matches!(r, Err((400, _)) | Err((404, _))), "{bad}: {r:?}");
    }
    // several indexes: one must be named
    call(
        &app,
        "PUT",
        "/studies/_design/s2",
        Some(json!({"indexes": {"t": {"index": "function(d) { index('default', d.title); }"}}})),
    )
    .await;
    let r = run(json!([{"$search": {"text": {"path": "title", "query": "x"}}}])).await;
    assert!(matches!(r, Err((400, _))), "{r:?}");
    let r = run(json!([{"$search": {"index": "t", "text": {"path": "title", "query": "x"}}}])).await;
    assert!(matches!(r, Err((400, _))), "{r:?}");
}
