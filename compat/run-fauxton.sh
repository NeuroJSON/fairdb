#!/usr/bin/env bash
# Fauxton (CouchDB's web interface, built by scripts/build-fauxton.sh into share/www) against
# fairdb: a headless Chromium (Playwright) logs in and walks its pages, checking that each
# shows what it is about, and makes changes through them (a database, documents, an index,
# permissions, a config option); console errors and failed requests are listed.
#
#   compat/run-fauxton.sh
#
# Needs Docker. fairdb runs in a container on a private network, as in run-elixir.sh.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
NET=fairdb-fauxton-net
FAIRDB=fairdb-fauxton
BROWSER_IMAGE=${PLAYWRIGHT_IMAGE:-mcr.microsoft.com/playwright:v1.49.1-noble}
HOST_IMAGE=${COUCHDB_IMAGE:-couchdb:3}
W=$ROOT/target/fauxton-check
[ -f "$ROOT/share/www/index.html" ] || "$ROOT/scripts/build-fauxton.sh"
cargo build -q --release -p fairdb
mkdir -p "$W"
cp "$ROOT/compat/fauxton/smoke.js" "$W/smoke.js"
cleanup() {
    docker rm -f "$FAIRDB" >/dev/null 2>&1 || true
    docker network rm "$NET" >/dev/null 2>&1 || true
}
trap cleanup EXIT
cleanup
docker network create "$NET" >/dev/null
docker run -d --name "$FAIRDB" --network "$NET" --network-alias fairdb \
    -v "$ROOT/target/release/fairdb:/usr/local/bin/fairdb:ro" -v "$ROOT/share/www:/www:ro" \
    -e COUCHDB_FAUXTON_DOCROOT=/www --entrypoint /usr/local/bin/fairdb "$HOST_IMAGE" \
    --data /tmp/fairdb-data --bind 0.0.0.0:15984 --admin adm:pass >/dev/null
docker run --rm --network "$NET" -v "$W:/w" -w /w -e HOME=/tmp -u "$(id -u):$(id -g)" "$BROWSER_IMAGE" sh -euc '
    [ -d node_modules/playwright ] || npm install --no-audit --no-fund playwright@1.49.1 >/dev/null 2>&1
    until node -e "fetch(\"http://fairdb:15984/_up\").then(r => process.exit(r.ok ? 0 : 1), () => process.exit(1))"; do sleep 0.5; done
    # a database with documents and a view to look at
    node -e "
      const h = {Authorization: \"Basic \" + Buffer.from(\"adm:pass\").toString(\"base64\"), \"Content-Type\": \"application/json\"};
      const put = (p, b) => fetch(\"http://fairdb:15984\" + p, {method: b === undefined ? \"PUT\" : (p.endsWith(\"_bulk_docs\") ? \"POST\" : \"PUT\"), headers: h, body: b && JSON.stringify(b)});
      (async () => {
        await put(\"/fx\");
        await put(\"/fx/_bulk_docs\", {docs: [{_id: \"d1\", n: 1}, {_id: \"d2\", n: 2}]});
        await put(\"/fx/_design/v\", {views: {n: {map: \"function(d) { emit(d.n, null); }\"}}});
      })();"
    sleep 1
    node smoke.js | tee result.txt
    grep -q "^0 page(s) failed" result.txt'
