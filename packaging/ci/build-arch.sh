#!/bin/bash
# Builds the Arch packages from a release tarball, in an Arch container (archlinux:base-devel).
#
#   build-arch.sh gamecore-VERSION.tar.gz OUTDIR
#
# OUTDIR gets gamecore-*.pkg.tar.zst, gamecore-ui-*.pkg.tar.zst and the PKGBUILD with the
# checksum of that tarball filled in (with gamecore.install: what an AUR package consists of).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"

tarball=$(realpath "$1")
out=$(realpath -m "$2")
version=$(version_of "$tarball")

pacman -Syu --noconfirm --needed base-devel cargo gtk4 libadwaita namcap

work=/tmp/gamecore-arch
rm -rf "$work"
mkdir -p "$work" "$out"
cp "$here/../arch/PKGBUILD" "$here/../arch/gamecore.install" "$tarball" "$work/"
grep -qx "_pkgver=$version" "$work/PKGBUILD" || {
    echo "PKGBUILD is not for version $version" >&2
    exit 1
}
sum=$(sha256sum "$tarball" | cut -d' ' -f1)
sed -i "s/^sha256sums=.*/sha256sums=('$sum')/" "$work/PKGBUILD"

as_builder "$work" makepkg --noconfirm
cd "$work"

echo "== namcap"
namcap PKGBUILD gamecore-[0-9]*.pkg.tar.zst gamecore-ui-[0-9]*.pkg.tar.zst | tee namcap.txt

cp gamecore-[0-9]*.pkg.tar.zst gamecore-ui-[0-9]*.pkg.tar.zst PKGBUILD gamecore.install "$out/"
ls -l "$out"
