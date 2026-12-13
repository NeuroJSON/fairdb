#!/usr/bin/env python3
"""Reading NeuroJSON datasets: the OpenNeuro digests (loaded beforehand, e.g. by bigdocs.py)
fetched whole and in part, listed, queried with Mango, views, full-text search and
aggregation, one request at a time and by many clients at once.

usage: njbench.py BASEURL DB [OUT.jsonl] [--quick]

BASEURL carries the credentials (http://adm:pass@127.0.0.1:5984). The indexes it needs are
made on the first run (`_design/njb`, a json index on the license); their build times are
reported apart. Each request is timed as the median of several runs on a kept-alive
connection; the concurrent ones run 16 clients for a few seconds each.
"""
import base64, http.client, json, statistics, sys, threading, time, urllib.parse

args = [a for a in sys.argv[1:] if not a.startswith("--")]
quick = "--quick" in sys.argv
base, db = args[0], args[1]
out = args[2] if len(args) > 2 else None
u = urllib.parse.urlparse(base)
AUTH = "Basic " + base64.b64encode(f"{u.username}:{u.password}".encode()).decode()
REPS = 3 if quick else 7
SECS = 2 if quick else 5


def conn():
    return http.client.HTTPConnection(u.hostname, u.port, timeout=900)


def req(c, method, path, body=None, accept=None):
    h = {"Authorization": AUTH}
    if body is not None:
        h["Content-Type"] = "application/json"
        if not isinstance(body, (bytes, str)):
            body = json.dumps(body)
    if accept:
        h["Accept"] = accept
    c.request(method, path, body=body, headers=h)
    r = c.getresponse()
    return r.status, r.read()


def emit(**kv):
    line = json.dumps(kv)
    if out:
        with open(out, "a") as f:
            f.write(line + "\n")


def q(s):
    return urllib.parse.quote(s, safe="")


c = conn()
D = f"/{db}"

# the largest digest and a middling one
st, b = req(c, "GET", f"{D}/_sizes?top=1000")
sizes = sorted(((d["body"]["bytes"], d["id"]) for d in json.loads(b)["docs"]), reverse=True)
big, mid = sizes[0][1], sizes[len(sizes) // 2][1]
print(f"{len(sizes)} documents; largest {big} ({sizes[0][0] / 1e6:.1f} MB), middling {mid} ({sizes[len(sizes) // 2][0] / 1e3:.0f} kB)")

# the indexes, built (timed) once
ddoc = {
    "views": {"links": {"map": "_datalinks"}},
    "indexes": {"ds": {
        "analyzer": {"name": "perfield", "default": "standard", "fields": {"license": "keyword"}},
        "index": "function (doc) { var d = doc['dataset_description.json'] || {}; if (d.Name) { index('default', d.Name); index('name', d.Name, {store: true}); } if (doc.README) index('default', doc.README); (d.Authors || []).forEach(function (a) { index('author', a, {facet: true}); }); if (d.License) index('license', d.License, {facet: true}); }",
    }},
}
st, b = req(c, "GET", f"{D}/_design/njb")
if st == 404:
    req(c, "PUT", f"{D}/_design/njb", ddoc)
req(c, "POST", f"{D}/_index", {"index": {"fields": ["dataset_description\\.json.License"]}, "ddoc": "njb-license", "name": "license"})


def build(name, method, path, body=None):
    t = time.perf_counter()
    st, b = req(c, method, path, body)
    dt = time.perf_counter() - t
    print(f"  build  {name:<44} {dt:8.2f} s  ({st})")
    emit(kind="build", name=name, seconds=dt, status=st)


print("first queries (index builds, when not built before):")
build("_datalinks view", "GET", f"{D}/_design/njb/_view/links?limit=1")
build("_search index", "GET", f"{D}/_design/njb/_search/ds?q=memory&limit=1")
build("view search index", "GET", f"{D}/_design/njb/_view/links/_search?q=id:{big}&limit=1")
build("json index (license)", "POST", f"{D}/_find", {"selector": {"dataset_description\\.json.License": "CC0"}, "limit": 1})

AUTHOR_Q = q('author:"Russell A. Poldrack"')
COUNTS = q('["license"]')
DESC = q("$.dataset_description\\.json")
FIRST_AUTHOR = q("$['dataset_description.json'].Authors[0]")
single = [
    # whole datasets and parts of them
    ("GET largest digest, JSON", "GET", f"{D}/{big}", None, None),
    ("GET largest digest, BJData", "GET", f"{D}/{big}", None, "application/bjdata"),
    ("GET middling digest, JSON", "GET", f"{D}/{mid}", None, None),
    ("_jpath dataset_description (largest)", "GET", f"{D}/{big}/_jpath/{DESC}", None, None),
    ("_jpath first author (ds000001)", "GET", f"{D}/ds000001/_jpath/{FIRST_AUTHOR}", None, None),
    ("_jpath one subject (ds000001)", "GET", f"{D}/ds000001/_jpath/{q('$.sub-01')}", None, None),
    ("_jpath a file's link (ds000001)", "GET", f"{D}/ds000001/_jpath/{q(chr(36) + '.sub-01.anat.sub-01_T1w' + chr(92) + '.nii' + chr(92) + '.gz')}", None, None),
    # listings
    ("_all_docs, 100 ids", "GET", f"{D}/_all_docs?limit=100", None, None),
    ("_all_docs, all ids", "GET", f"{D}/_all_docs", None, None),
    ("_changes, 100", "GET", f"{D}/_changes?limit=100", None, None),
    # Mango
    ("_find license=CC0, index, 25 ids", "POST", f"{D}/_find", {"selector": {"dataset_description\\.json.License": "CC0"}, "fields": ["_id"], "limit": 25}, None),
    ("_find license=CC0, index, all ids", "POST", f"{D}/_find", {"selector": {"dataset_description\\.json.License": "CC0"}, "fields": ["_id"], "limit": 5000}, None),
    ("_find BIDSVersion, scan, all ids", "POST", f"{D}/_find", {"selector": {"dataset_description\\.json.BIDSVersion": "1.0.2"}, "fields": ["_id"], "limit": 5000}, None),
    ("_find Name $regex, scan", "POST", f"{D}/_find", {"selector": {"dataset_description\\.json.Name": {"$regex": "(?i)memory"}}, "fields": ["_id", "dataset_description\\.json.Name"], "limit": 5000}, None),
    ("_find Authors $elemMatch, scan", "POST", f"{D}/_find", {"selector": {"dataset_description\\.json.Authors": {"$elemMatch": {"$regex": "Poldrack"}}}, "fields": ["_id"], "limit": 5000}, None),
    ("_find sub-01 $exists, scan", "POST", f"{D}/_find", {"selector": {"sub-01": {"$exists": True}}, "fields": ["_id"], "limit": 5000}, None),
    # views
    ("_datalinks, one dataset's links", "GET", f"{D}/_design/njb/_view/links?start_key={q(json.dumps([big]))}&end_key={q(json.dumps([big, {}]))}", None, None),
    ("_datalinks, 100 rows from a key", "GET", f"{D}/_design/njb/_view/links?start_key={q(json.dumps(['ds003']))}&limit=100", None, None),
    ("view _find .nii.gz of one dataset", "POST", f"{D}/_design/njb/_view/links/_find", {"selector": {"key": {"$gte": [big], "$lt": [big, {}]}, "key.1": ".nii.gz"}, "limit": 1000}, None),
    # full-text search
    ("_search memory, 25", "GET", f"{D}/_design/njb/_search/ds?q=memory&limit=25", None, None),
    ("_search author phrase + license counts", "GET", f"{D}/_design/njb/_search/ds?q={AUTHOR_Q}&counts={COUNTS}", None, None),
    ("_search prefix schiz*", "GET", f"{D}/_design/njb/_search/ds?q={q('schiz*')}&limit=25", None, None),
    ("view _search *T1w*, 25", "GET", f"{D}/_design/njb/_view/links/_search?q={q('value.file:*T1w*')}&limit=25", None, None),
    ("view _search .nii.gz, 200", "GET", f"{D}/_design/njb/_view/links/_search?q={q('value.suffix:nii.gz')}&limit=200", None, None),
    # aggregation
    ("_aggregate datasets by license", "POST", f"{D}/_aggregate", {"pipeline": [{"$sortByCount": "$dataset_description\\.json.License"}]}, None),
    ("_aggregate top authors", "POST", f"{D}/_aggregate", {"pipeline": [{"$unwind": "$dataset_description\\.json.Authors"}, {"$sortByCount": "$dataset_description\\.json.Authors"}, {"$limit": 10}]}, None),
    ("_aggregate NIfTI bytes per dataset", "POST", f"{D}/_aggregate", {"pipeline": [{"$search": {"view": "njb/links", "text": {"query": ".nii.gz", "path": "value.suffix"}}}, {"$group": {"_id": {"$arrayElemAt": ["$key", 0]}, "bytes": {"$sum": {"$arrayElemAt": ["$key", 2]}}}}, {"$sort": {"bytes": -1}}, {"$limit": 5}]}, None),
]

print(f"\none request at a time (median of {REPS}):")
for name, method, path, body, accept in single:
    times, size, st = [], 0, 0
    for _ in range(REPS):
        t = time.perf_counter()
        st, b = req(c, method, path, body, accept)
        times.append(time.perf_counter() - t)
        size = len(b)
    med = statistics.median(times)
    flag = "" if st == 200 else f"  status {st}: {b[:120]!r}"
    print(f"  {name:<44} {med * 1000:9.1f} ms  {size / 1e3:10.1f} kB{flag}")
    emit(kind="single", name=name, ms=med * 1000, bytes=size, status=st)

# the digests that have a dataset description (design documents and a few others do not)
st, b = req(c, "POST", f"{D}/_find", {"selector": {"dataset_description\\.json": {"$exists": True}}, "fields": ["_id"], "limit": 100000})
described = [d["_id"] for d in json.loads(b)["docs"]] if st == 200 else [i for _, i in sizes]

concurrent = [
    ("_jpath dataset_description", "GET", lambda i: f"{D}/{q(described[i % len(described)])}/_jpath/{DESC}", None),
    ("GET middling-size digests", "GET", lambda i: f"{D}/{sizes[len(sizes) // 2 + i % 50][1]}", None),
    ("_find license, index, 25", "POST", lambda i: f"{D}/_find", {"selector": {"dataset_description\\.json.License": "CC0"}, "fields": ["_id"], "limit": 25}),
    ("_search, 25", "GET", lambda i: f"{D}/_design/njb/_search/ds?q={['memory', 'reward', 'visual', 'motor'][i % 4]}&limit=25", None),
    ("_datalinks, one dataset", "GET", lambda i: f"{D}/_design/njb/_view/links?start_key={q(json.dumps([sizes[i % len(sizes)][1]]))}&end_key={q(json.dumps([sizes[i % len(sizes)][1], {}]))}", None),
    ("view _search, 25", "GET", lambda i: f"{D}/_design/njb/_view/links/_search?q={q('value.suffix:' + ['nii.gz', 'tsv', 'json', 'edf'][i % 4])}&limit=25", None),
]

print(f"\n16 clients for {SECS} s each:")
for name, method, path_of, body in concurrent:
    lat, errors, stop = [], [0], time.time() + SECS
    lock = threading.Lock()

    def worker(w):
        cc = conn()
        i = w
        mine = []
        while time.time() < stop:
            t = time.perf_counter()
            st, _ = req(cc, method, path_of(i), body)
            mine.append(time.perf_counter() - t)
            if st != 200:
                errors[0] += 1
            i += 16
        with lock:
            lat.extend(mine)

    ths = [threading.Thread(target=worker, args=(w,)) for w in range(16)]
    t0 = time.time()
    for t in ths:
        t.start()
    for t in ths:
        t.join()
    el = time.time() - t0
    lat.sort()
    p = lambda f: lat[min(len(lat) - 1, int(len(lat) * f))] * 1000
    print(f"  {name:<44} {len(lat) / el:9.0f} /s   p50 {p(0.5):7.1f} ms   p99 {p(0.99):7.1f} ms" + (f"   errors {errors[0]}" if errors[0] else ""))
    emit(kind="concurrent", name=name, rps=len(lat) / el, p50=p(0.5), p99=p(0.99), errors=errors[0])
