#!/bin/sh
# macOS packages of a built server: a .pkg installer and a .tar.gz.
#
#   packaging/macos/build.sh BINARY WWW_DIR OUT_DIR [ARCH_NAME]
#
# BINARY: a universal binary (lipo of the arm64 and x86_64 builds) or one architecture's;
# ARCH_NAME names the files (universal by default).
set -eu
BIN=$1
WWW=$2
OUT=$3
ARCH=${4:-universal}
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

T=$WORK/loungedb-$VERSION-macos-$ARCH
mkdir -p "$T/bin" "$T/share"
install -m 755 "$BIN" "$T/bin/loungedb"
cp -R "$WWW" "$T/share/www"
cp "$ROOT/packaging/loungedb.ini" "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$T/"
tar -C "$WORK" -czf "$OUT/loungedb-$VERSION-macos-$ARCH.tar.gz" "loungedb-$VERSION-macos-$ARCH"

R=$WORK/root
mkdir -p "$R/usr/local/bin" "$R/usr/local/share/loungedb" "$R/usr/local/etc/loungedb" \
    "$R/usr/local/share/doc/loungedb" "$R/Library/LaunchDaemons"
install -m 755 "$BIN" "$R/usr/local/bin/loungedb"
cp -R "$WWW" "$R/usr/local/share/loungedb/www"
install -m 644 "$ROOT/packaging/loungedb.ini" "$R/usr/local/etc/loungedb/loungedb.ini.default"
install -m 644 "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$R/usr/local/share/doc/loungedb/"
install -m 644 "$HERE/org.neurojson.loungedb.plist" "$R/Library/LaunchDaemons/"
pkgbuild --root "$R" --scripts "$HERE/scripts" --identifier org.neurojson.loungedb \
    --version "$VERSION" --install-location / "$OUT/loungedb-$VERSION-macos-$ARCH.pkg"
ls -l "$OUT"
