#!/bin/sh
# Builds gui/bin/fairbird inside a Rocky Linux 8 container, so the binary needs no glibc
# newer than 2.28 and runs on RHEL/Rocky 8+, Debian 10+ and Ubuntu 18.04+.  A binary built
# on a newer system needs that system's glibc (Ubuntu 22.04: 2.34).
#
#   docker run --rm -v "$PWD:/src" -w /src rockylinux:8 sh gui/packaging/linux/build-el8.sh
#
# Rocky 8 has no Lazarus package, so this installs FPC 3.2.2 from its release tarball and
# builds lazbuild from the Lazarus source; lazbuild then compiles the LCL it needs.
set -eu
FPC_VERSION=3.2.2
LAZ_TAG=lazarus_2_2_6
ARCH=$(uname -m)
SRC=$(pwd)
WORK=/tmp/fbbuild
mkdir -p "$WORK"

dnf install -y -q gtk2-devel make binutils gcc tar gzip >/dev/null

cd "$WORK"
curl -fsSL --retry 3 -o fpc.tar \
    "https://downloads.freepascal.org/fpc/dist/$FPC_VERSION/$ARCH-linux/fpc-$FPC_VERSION.$ARCH-linux.tar"
tar -xf fpc.tar
# install.sh asks for the prefix, then whether to install the docs, the demos and the
# textmode IDE's extras: /usr, then no to each
(cd "fpc-$FPC_VERSION.$ARCH-linux" && printf '/usr\nn\nn\nn\n' | ./install.sh >/dev/null)
fpc -iV

curl -fsSL --retry 3 -o lazarus.tar.gz \
    "https://gitlab.com/freepascal.org/lazarus/lazarus/-/archive/$LAZ_TAG/lazarus-$LAZ_TAG.tar.gz"
tar -xzf lazarus.tar.gz
mv "lazarus-$LAZ_TAG" lazarus
make -s -C lazarus lazbuild >/dev/null

cd "$SRC"
make -C gui LAZBUILD="$WORK/lazarus/lazbuild" LAZDIR="$WORK/lazarus"
objdump -T gui/bin/fairbird | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1
