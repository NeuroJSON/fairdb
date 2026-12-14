#!/bin/sh
# macOS packages of a built server: a .pkg installer and a .tar.gz.
#
#   packaging/macos/build.sh BINARY WWW_DIR OUT_DIR [ARCH_NAME]
#
# BINARY: a universal binary (lipo of the arm64 and x86_64 builds) or one architecture's;
# ARCH_NAME names the files (universal by default).  With FAIRBIRD_APP naming a built
# FairBird.app (gui/: make app), the installer puts it in /Applications too.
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

T=$WORK/fairdb-$VERSION-macos-$ARCH
mkdir -p "$T/bin" "$T/share"
install -m 755 "$BIN" "$T/bin/fairdb"
cp -R "$WWW" "$T/share/www"
cp "$ROOT/packaging/fairdb.ini" "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$T/"
tar -C "$WORK" -czf "$OUT/fairdb-$VERSION-macos-$ARCH.tar.gz" "fairdb-$VERSION-macos-$ARCH"

R=$WORK/root
mkdir -p "$R/usr/local/bin" "$R/usr/local/share/fairdb" "$R/usr/local/etc/fairdb" \
    "$R/usr/local/share/doc/fairdb" "$R/Library/LaunchDaemons"
install -m 755 "$BIN" "$R/usr/local/bin/fairdb"
cp -R "$WWW" "$R/usr/local/share/fairdb/www"
install -m 644 "$ROOT/packaging/fairdb.ini" "$R/usr/local/etc/fairdb/fairdb.ini.default"
install -m 644 "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$R/usr/local/share/doc/fairdb/"
install -m 644 "$HERE/org.neurojson.fairdb.plist" "$R/Library/LaunchDaemons/"
if [ -n "${FAIRBIRD_APP:-}" ] && [ -d "$FAIRBIRD_APP" ]; then
    mkdir -p "$R/Applications"
    cp -R "$FAIRBIRD_APP" "$R/Applications/FairBird.app"
fi
# A bundle in a pkg is relocatable by default: the installer puts it over any copy of the
# same app it already knows of (the build folder, on the machine that built it) instead of
# in /Applications.  The component list says to install it where it is put.
PLIST=
if [ -d "$R/Applications/FairBird.app" ]; then
    pkgbuild --analyze --root "$R" "$OUT/components.plist"
    i=0
    while plutil -extract "$i" xml1 -o /dev/null "$OUT/components.plist" 2>/dev/null; do
        plutil -replace "$i.BundleIsRelocatable" -bool NO "$OUT/components.plist"
        i=$((i + 1))
    done
    PLIST="$OUT/components.plist"
fi
pkgbuild --root "$R" ${PLIST:+--component-plist "$PLIST"} --scripts "$HERE/scripts" --identifier org.neurojson.fairdb \
    --version "$VERSION" --install-location / "$OUT/fairdb-$VERSION-macos-$ARCH.pkg"
[ -z "$PLIST" ] || rm -f "$PLIST"
ls -l "$OUT"
