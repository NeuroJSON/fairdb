#!/bin/sh
# Linux packages of FairBird: a .tar.gz, a .deb and (where rpmbuild is) an .rpm.
#
#   gui/packaging/linux/build.sh BINARY OUT_DIR
#
# BINARY: gui/bin/fairbird.  A package of its own, not part of the server's: it needs GTK 2,
# which a server has no use for.  The release builds it in Rocky Linux 8 (build-el8.sh), and
# it runs on RHEL/Rocky 8, Debian 10, Ubuntu 18.04 and later.
set -eu
BIN=$1
OUT=$2
HERE=$(cd "$(dirname "$0")" && pwd)
GUI=$(cd "$HERE/../.." && pwd)
ROOT=$(cd "$GUI/.." && pwd)
VERSION=$(sed -n "s/.*FbVersion = '\([0-9.]*\)'.*/\1/p" "$GUI/fbcli.pas")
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
cp "$BIN" "$WORK/fairbird"
BIN=$WORK/fairbird
if command -v strip >/dev/null; then
    strip "$BIN"
fi

# icons for the desktop, at the sizes the hicolor theme looks for
ICONS=$WORK/icons
mkdir -p "$ICONS"
for n in 16 32 48 64 128 256; do
    if command -v convert >/dev/null; then
        convert "$GUI/icons/fairbird.png" -resize ${n}x$n "$ICONS/$n.png"
    else
        cp "$GUI/icons/fairbird.png" "$ICONS/$n.png"
    fi
done

# the tar file: everything under one directory
T=$WORK/fairbird-$VERSION-linux-$ARCH
mkdir -p "$T"
install -m 755 "$BIN" "$T/fairbird"
cp "$GUI/icons/fairbird.png" "$GUI/packaging/linux/fairbird.desktop" "$GUI/README.md" \
    "$ROOT/LICENSE" "$ROOT/NOTICE" "$T/"
tar -C "$WORK" -czf "$OUT/fairbird-$VERSION-linux-$ARCH.tar.gz" "fairbird-$VERSION-linux-$ARCH"

# the installed tree, shared by the .deb and the .rpm
R=$WORK/root
install -D -m 755 "$BIN" "$R/usr/bin/fairbird"
install -D -m 644 "$GUI/packaging/linux/fairbird.desktop" "$R/usr/share/applications/fairbird.desktop"
for n in 16 32 48 64 128 256; do
    install -D -m 644 "$ICONS/$n.png" "$R/usr/share/icons/hicolor/${n}x$n/apps/fairbird.png"
done
install -d "$R/usr/share/doc/fairbird"
install -m 644 "$GUI/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$R/usr/share/doc/fairbird/"

if command -v dpkg-deb >/dev/null; then
    D=$WORK/deb
    cp -a "$R" "$D"
    mkdir -p "$D/DEBIAN"
    cat >"$D/DEBIAN/control" <<CONTROL
Package: fairbird
Version: $VERSION
Section: database
Priority: optional
Architecture: $DEB_ARCH
Depends: libc6, libgtk2.0-0
Recommends: fairdb, curl
Installed-Size: $(du -sk "$R" | cut -f1)
Maintainer: NeuroJSON project <https://github.com/NeuroJSON/fairdb/issues>
Homepage: https://github.com/NeuroJSON/fairdb
Description: desktop client for FairDB and CouchDB
 FairBird browses and manages FairDB and CouchDB servers: databases,
 documents, attachments and N-D arrays, queries, access, users and
 replication, and runs a FairDB server on this computer.
CONTROL
    dpkg-deb --root-owner-group -Zxz --build "$D" "$OUT/fairbird_${VERSION}_$DEB_ARCH.deb" >/dev/null
fi

if command -v rpmbuild >/dev/null; then
    mkdir -p "$WORK/rpm/SPECS"
    cat >"$WORK/rpm/SPECS/fairbird.spec" <<SPEC
Name: fairbird
Version: $VERSION
Release: 1
Summary: Desktop client for FairDB and CouchDB
License: Apache-2.0
URL: https://github.com/NeuroJSON/fairdb
Requires: gtk2
Recommends: fairdb
%global __os_install_post %{nil}
%global debug_package %{nil}

%description
FairBird browses and manages FairDB and CouchDB servers: databases, documents,
attachments and N-D arrays, queries, access, users and replication, and runs a
FairDB server on this computer.

%install
cp -a $R/. %{buildroot}/

%files
/usr/bin/fairbird
/usr/share/applications/fairbird.desktop
/usr/share/icons/hicolor/*/apps/fairbird.png
%doc /usr/share/doc/fairbird
SPEC
    rpmbuild -bb --quiet --define "_topdir $WORK/rpm" --target "$ARCH" \
        "$WORK/rpm/SPECS/fairbird.spec"
    cp "$WORK"/rpm/RPMS/*/fairbird-*.rpm "$OUT/"
fi
ls -l "$OUT"/fairbird*
