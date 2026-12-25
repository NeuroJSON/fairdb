#!/bin/sh
# Starts the server with the image's settings, those in /etc/fairdb/local.d and any options
# given; `restore ...` runs fairdb's restore, and anything else is a command to run instead.
set -eu
case "${1:-}" in
    "" | -*) ;;
    restore) exec fairdb "$@" ;;
    *) exec "$@" ;;
esac
# the names the couchdb image uses; FAIRDB_ADMINS=name:password,... has more than one
if [ -n "${COUCHDB_USER:-}" ] && [ -n "${COUCHDB_PASSWORD:-}" ]; then
    case "$COUCHDB_USER$COUCHDB_PASSWORD" in
        *,*)
            echo "COUCHDB_USER and COUCHDB_PASSWORD cannot have a comma here:" \
                "set such an admin in [admins] in /etc/fairdb/local.d/admins.ini" >&2
            exit 2
            ;;
    esac
    FAIRDB_ADMINS="$COUCHDB_USER:$COUCHDB_PASSWORD${FAIRDB_ADMINS:+,$FAIRDB_ADMINS}"
    export FAIRDB_ADMINS
fi
unset COUCHDB_USER COUCHDB_PASSWORD
# the settings files first, in order, then the options given, which win
n=$#
for f in /etc/fairdb/fairdb.ini /etc/fairdb/local.d/*.ini; do
    if [ -f "$f" ]; then
        set -- "$@" --config "$f"
    fi
done
while [ "$n" -gt 0 ]; do
    a=$1
    shift
    set -- "$@" "$a"
    n=$((n - 1))
done
exec fairdb --data /var/lib/fairdb "$@"
