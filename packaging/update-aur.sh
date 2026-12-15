#!/bin/sh
# Makes packaging/aur/, the AUR source package of GameCore, from packaging/arch/ for the
# release tag of the version in packaging/arch/PKGBUILD. packaging/aur/ holds exactly what the
# AUR repository `gamecore` holds; to publish, copy its files into a clone of that repository.
#
#   packaging/update-aur.sh [TARBALL]   after the tag is pushed: fill in the checksum of the
#                                       tag's tarball, write .SRCINFO
#   packaging/update-aur.sh --check     offline, for CI: is packaging/aur/ what packaging/arch/
#                                       makes for its version?
#
# Without TARBALL the tarball GitHub serves for the tag is downloaded. The PKGBUILD in
# packaging/arch/ keeps sha256sums=('SKIP'), because the tarball of a tag only exists after
# the tag; the one in packaging/aur/ has the real checksum. `makepkg --printsrcinfo` writes
# .SRCINFO: on a machine without pacman, run this under `nix shell nixpkgs#pacman`.
set -eu

if [ $# -gt 0 ] && [ "$1" != --check ]; then
    tarball=$(realpath "$1")
fi
cd "$(dirname "$0")"
arch=arch
aur=aur
pkgver_of() { sed -n 's/^_pkgver=//p' "$1"; }
version=$(pkgver_of "$arch/PKGBUILD")
repo=$(sed -n "s/^_repo='\(.*\)'$/\1/p" "$arch/PKGBUILD")

if [ "${1:-}" = --check ]; then
    have=$(pkgver_of "$aur/PKGBUILD")
    if [ "$have" != "$version" ]; then
        # the step between raising the version and pushing the tag
        echo "packaging/aur is for $have, packaging/arch for $version:" \
            "run packaging/update-aur.sh once the tag v$version is pushed"
        exit 0
    fi
    fail=0
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    sed '/^sha256sums=/d' "$arch/PKGBUILD" > "$work/arch"
    sed '/^sha256sums=/d' "$aur/PKGBUILD" > "$work/aur"
    # all but the checksum: a change to packaging/arch/ needs update-aur.sh (and a pkgrel)
    if ! diff -u "$work/arch" "$work/aur"; then
        echo "packaging/aur/PKGBUILD differs from packaging/arch/PKGBUILD" >&2
        fail=1
    fi
    if ! diff -u "$arch/gamecore.install" "$aur/gamecore.install"; then
        echo "packaging/aur/gamecore.install differs from packaging/arch/" >&2
        fail=1
    fi
    sum=$(sed -n "s/^sha256sums=('\([0-9a-f]\{64\}\)')$/\1/p" "$aur/PKGBUILD")
    if [ -z "$sum" ]; then
        echo "packaging/aur/PKGBUILD has no checksum" >&2
        fail=1
    elif ! grep -qx "	sha256sums = $sum" "$aur/.SRCINFO"; then
        echo "packaging/aur/.SRCINFO does not have the checksum of the PKGBUILD" >&2
        fail=1
    fi
    if ! grep -qx "	pkgver = $(printf '%s' "$version" | tr -d -)" "$aur/.SRCINFO"; then
        echo "packaging/aur/.SRCINFO is not for version $version" >&2
        fail=1
    fi
    [ "$fail" = 0 ] && echo "packaging/aur is the AUR package of $version"
    exit "$fail"
fi

command -v makepkg > /dev/null || {
    echo "update-aur: makepkg not found; on NixOS: nix shell nixpkgs#pacman -c $0 $*" >&2
    exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -z "${tarball:-}" ]; then
    tarball=$work/gamecore-$version.tar.gz
    curl -fsSL --retry 3 -o "$tarball" "$repo/archive/refs/tags/v$version.tar.gz"
fi
# the PKGBUILD expects this directory inside
test "$(tar -tzf "$tarball" | head -n 1)" = "gamecore-$version/" || {
    echo "update-aur: $tarball is not the tarball of gamecore $version" >&2
    exit 1
}
sum=$(sha256sum "$tarball" | cut -d' ' -f1)

sed "s/^sha256sums=.*/sha256sums=('$sum')/" "$arch/PKGBUILD" > "$aur/PKGBUILD"
cp "$arch/gamecore.install" "$aur/gamecore.install"
# pacman from nixpkgs has its makepkg.conf in its own etc/, not in /etc
if [ ! -e /etc/makepkg.conf ] && [ -z "${MAKEPKG_CONF:-}" ]; then
    MAKEPKG_CONF=$(dirname "$(dirname "$(readlink -f "$(command -v makepkg)")")")/etc/makepkg.conf
    export MAKEPKG_CONF
fi
(cd "$aur" && makepkg --printsrcinfo) > "$work/srcinfo"
mv "$work/srcinfo" "$aur/.SRCINFO"
echo "packaging/aur: gamecore $version, sha256 $sum"
