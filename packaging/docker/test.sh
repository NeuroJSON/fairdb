#!/bin/bash
# Checks a built image: packaging/docker/test.sh IMAGE
# It starts, serves Fauxton, keeps its data in a volume over containers, reads mounted
# settings, wants an admin, restores a backup, and stops when told. What it makes is named
# fairdb-imagetest-PID, and removed at the end.
set -euo pipefail
IMAGE=$1
N=fairdb-imagetest-$$
CONF=$(mktemp -d)
cleanup() {
    docker rm -f "$N" >/dev/null 2>&1 || true
    docker volume rm "$N-data" "$N-backup" "$N-new" >/dev/null 2>&1 || true
    rm -rf "$CONF"
}
trap cleanup EXIT
fail() {
    echo "FAILED: $*" >&2
    docker logs "$N" 2>&1 | tail -20 >&2 || true
    exit 1
}
start() { # VOLUME [docker options...]
    local v=$1
    shift
    docker rm -f "$N" >/dev/null 2>&1 || true
    docker run -d --name "$N" -p 127.0.0.1::5984 -v "$v:/var/lib/fairdb" -v "$N-backup:/backup" \
        -v "$CONF:/etc/fairdb/local.d:ro" "$@" "$IMAGE" >/dev/null
    U=http://$(docker port "$N" 5984/tcp | head -1)
    for _ in $(seq 50); do
        curl -fsS -m 5 -o /dev/null "$U/_up" 2>/dev/null && return
        sleep 0.2
    done
    fail "no answer at $U"
}
get() { curl -fsS -m 10 -u "adm:p:w d" "$@"; }

# a comma, and no admin at all
! docker run --rm "$IMAGE" 2>/dev/null || fail "started without an admin"
! docker run --rm -e COUCHDB_USER=a -e COUCHDB_PASSWORD=b,c "$IMAGE" 2>/dev/null || fail "took a comma"

# the backup volume has to be the server's to write
docker run --rm -u 0 -v "$N-backup:/backup" "$IMAGE" chown 5984:5984 /backup
printf '[backup]\ndir = /nowhere\n' >"$CONF/10-first.ini"
printf '[backup]\ndir = /backup\n[couchdb]\nmax_document_size = 1234567\n' >"$CONF/20-second.ini"
chmod 755 "$CONF"
chmod 644 "$CONF"/*
ADMIN=(-e COUCHDB_USER=adm -e "COUCHDB_PASSWORD=p:w d")

start "$N-data" "${ADMIN[@]}"
get "$U/_all_dbs" >/dev/null || fail "the admin cannot log in"
[ "$(curl -s -m 10 -o /dev/null -w '%{http_code}' "$U/_all_dbs")" = 401 ] || fail "open to everyone"
get "$U/_utils/" | grep -qi fauxton || fail "no Fauxton"
get "$U/_node/_local/_config/couchdb/max_document_size" | grep -q 1234567 || fail "local.d is not read"
[ "$(docker exec "$N" id -u)" = 5984 ] || fail "runs as another user"
get -X PUT "$U/db" >/dev/null
get -X PUT "$U/db/d" -d '{"v":42}' >/dev/null
get -X POST "$U/_backup" -H 'Content-Type: application/json' -d '{"wait":true}' >"$CONF/backup" || fail "backup"
B=$(grep -o '"backup":"[^"]*"' "$CONF/backup" | head -1 | cut -d'"' -f4)
t=$SECONDS
docker stop -t 30 "$N" >/dev/null
[ $((SECONDS - t)) -lt 10 ] || fail "does not stop when told"
[ "$(docker inspect -f '{{.State.ExitCode}}' "$N")" = 0 ] || fail "stopped with an error"

start "$N-data" "${ADMIN[@]}"
get "$U/db/d" | grep -q '"v":42' || fail "the data is gone with the container"
for _ in $(seq 40); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$N")" = healthy ] && break
    sleep 1
done
[ "$(docker inspect -f '{{.State.Health.Status}}' "$N")" = healthy ] || fail "not healthy"

docker run --rm -v "$N-backup:/backup" -v "$N-new:/var/lib/fairdb" "$IMAGE" \
    restore "/backup/$B" --data /var/lib/fairdb >/dev/null || fail "restore"
start "$N-new" "${ADMIN[@]}"
get "$U/db/d" | grep -q '"v":42' || fail "the restored server has no data"
echo "ok: $IMAGE ($(docker image inspect -f '{{.Size}}' "$IMAGE" | awk '{printf "%.0f MB", $1/1e6}'))"
