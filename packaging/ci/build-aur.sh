#!/bin/bash
# Builds the AUR package as someone who installs it from the AUR would, in a fresh Arch
# container (archlinux): makepkg as an unprivileged user, the source downloaded from the URL in
# the PKGBUILD and checked against its checksum, then namcap.
#
#   build-aur.sh AURDIR OUTDIR
#
# AURDIR is packaging/aur. OUTDIR gets the packages and namcap.txt. Fails when .SRCINFO is not
# what makepkg makes of the PKGBUILD. Downloads the tarball: needs the tag on GitHub.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"

aur=$(realpath "$1")
out=$(realpath -m "$2")

pacman -Syu --noconfirm --needed base-devel cargo gtk4 libadwaita namcap

work=/tmp/gamecore-aur
rm -rf "$work"
mkdir -p "$work" "$out"
# what a clone of the AUR repository holds
cp "$aur/PKGBUILD" "$aur/.SRCINFO" "$aur/gamecore.install" "$aur/LICENSE" "$work/"

echo "== .SRCINFO is what makepkg makes of the PKGBUILD"
as_builder "$work" sh -c 'makepkg --printsrcinfo > srcinfo.new'
diff -u "$work/.SRCINFO" "$work/srcinfo.new"
echo "yes"

as_builder "$work" makepkg --noconfirm
cd "$work"

echo "== namcap"
namcap PKGBUILD gamecore-[0-9]*.pkg.tar.zst gamecore-ui-[0-9]*.pkg.tar.zst | tee namcap.txt

cp gamecore-[0-9]*.pkg.tar.zst gamecore-ui-[0-9]*.pkg.tar.zst namcap.txt "$out/"
ls -l "$out"
