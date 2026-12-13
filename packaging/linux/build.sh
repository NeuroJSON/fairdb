#!/bin/sh
# Linux packages of a built server: a .tar.gz, a .deb and (where rpmbuild is) an .rpm.
#
#   packaging/linux/build.sh BINARY WWW_DIR OUT_DIR
#
# BINARY: target/release/fairdb; WWW_DIR: Fauxton's files (scripts/build-fauxton.sh makes
# share/www); the architecture is the machine's (uname -m).
set -eu
BIN=$1
WWW=$2
OUT=$3
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
ARCH=$(uname -m)
case $ARCH in
    x86_64) DEB_ARCH=amd64 ;;
    aarch64 | arm64) ARCH=aarch64 DEB_ARCH=arm64 ;;
    *) DEB_ARCH=$ARCH ;;
esac
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
# without its symbols (a third of its size)
cp "$BIN" "$WORK/fairdb"
BIN=$WORK/fairdb
if command -v strip >/dev/null; then
    strip "$BIN"
fi

# the tar file: everything under one directory
T=$WORK/fairdb-$VERSION-linux-$ARCH
mkdir -p "$T/bin" "$T/share"
install -m 755 "$BIN" "$T/bin/fairdb"
cp -r "$WWW" "$T/share/www"
cp "$ROOT/packaging/fairdb.ini" "$HERE/fairdb.service" "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$T/"
tar -C "$WORK" -czf "$OUT/fairdb-$VERSION-linux-$ARCH.tar.gz" "fairdb-$VERSION-linux-$ARCH"

# the installed tree, shared by the .deb and the .rpm
R=$WORK/root
install -D -m 755 "$BIN" "$R/usr/bin/fairdb"
mkdir -p "$R/usr/share/fairdb"
cp -r "$WWW" "$R/usr/share/fairdb/www"
install -D -m 644 "$ROOT/packaging/fairdb.ini" "$R/etc/fairdb/fairdb.ini"
install -D -m 644 "$HERE/fairdb.service" "$R/usr/lib/systemd/system/fairdb.service"
install -d "$R/usr/share/doc/fairdb"
install -m 644 "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$R/usr/share/doc/fairdb/"

if command -v dpkg-deb >/dev/null; then
    D=$WORK/deb
    cp -a "$R" "$D"
    mkdir -p "$D/DEBIAN"
    cat >"$D/DEBIAN/control" <<CONTROL
Package: fairdb
Version: $VERSION
Section: database
Priority: optional
Architecture: $DEB_ARCH
Depends: libc6 (>= 2.28), passwd
Installed-Size: $(du -sk "$R" | cut -f1)
Maintainer: NeuroJSON project <https://github.com/NeuroJSON/fairdb/issues>
Homepage: https://github.com/NeuroJSON/fairdb
Description: CouchDB-compatible document database storing BJData
 FairDB answers CouchDB 3's HTTP API and replication protocol, stores
 documents as BJData, and reads N-D arrays by region. Fauxton, CouchDB's
 web interface, is included.
CONTROL
    echo /etc/fairdb/fairdb.ini >"$D/DEBIAN/conffiles"
    install -m 755 "$HERE/postinst" "$HERE/prerm" "$HERE/postrm" "$D/DEBIAN/"
    dpkg-deb --root-owner-group -Zxz --build "$D" "$OUT/fairdb_${VERSION}_$DEB_ARCH.deb" >/dev/null
fi

if command -v rpmbuild >/dev/null; then
    rpmbuild -bb --quiet \
        --define "_topdir $WORK/rpm" \
        --define "pkg_version $VERSION" \
        --define "pkg_root $R" \
        --define "pkg_scripts $HERE" \
        --target "$ARCH" \
        "$HERE/fairdb.spec" >/dev/null
    cp "$WORK"/rpm/RPMS/*/fairdb-*.rpm "$OUT/"
fi
ls -l "$OUT"
