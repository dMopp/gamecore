#!/bin/bash
# Builds the Debian packages from a release tarball, in a Debian 13 container (debian:13).
#
#   build-deb.sh gamecore-VERSION.tar.gz OUTDIR
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"

tarball=$(realpath "$1")
out=$(realpath -m "$2")
version=$(version_of "$tarball")
deb_version=$(printf '%s' "$version" | sed 's/-/~/')
head -n 1 "$here/../deb/debian/changelog" | grep -qF "gamecore ($deb_version-" || {
    echo "debian/changelog is not for version $version" >&2
    exit 1
}

sh "$here/setup-debian.sh"

work=/tmp/gamecore-deb
rm -rf "$work"
mkdir -p "$work" "$out"
tar -xf "$tarball" -C "$work"
cp -r "$work/gamecore-$version/packaging/deb/debian" "$work/gamecore-$version/debian"
as_builder "$work" sh -ec "cd gamecore-$version && dpkg-buildpackage -b -us -uc"

cp "$work"/gamecore_*.deb "$work"/gamecore-ui_*.deb "$out/"
echo "== lintian"
lintian "$out"/*.deb || true
ls -l "$out"
