#!/bin/bash
# Builds the RPMs from a release tarball, in a Fedora container (fedora:45).
#
#   build-rpm.sh gamecore-VERSION.tar.gz OUTDIR
#
# OUTDIR gets gamecore-*.rpm, gamecore-ui-*.rpm and the source RPM, which carries the vendored
# crates and so builds without network (mock, COPR).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"

tarball=$(realpath "$1")
out=$(realpath -m "$2")
version=$(version_of "$tarball")
spec=$here/../rpm/gamecore.spec
grep -qx "%global upstream_version $version" "$spec" || {
    echo "gamecore.spec is not for version $version" >&2
    exit 1
}

dnf -y install rpm-build rpmlint util-linux xz 'dnf5-command(builddep)'
dnf -y builddep "$spec"

top=/tmp/gamecore-rpm
rm -rf "$top"
mkdir -p "$top/SOURCES" "$top/vendor" "$out"
cp "$tarball" "$top/SOURCES/"
cp "$spec" "$top/gamecore.spec"

# shellcheck disable=SC2016  # expanded by the inner shell
as_builder "$top" bash -euo pipefail -c '
    version=$1
    echo "== vendoring the crates of both programs"
    tar -xf "SOURCES/gamecore-$version.tar.gz" -C vendor
    (
        cd "vendor/gamecore-$version"
        cargo vendor --locked --versioned-dirs --sync ui/Cargo.toml vendor > /dev/null
        tar -cJf "../../SOURCES/gamecore-$version-vendor.tar.xz" vendor
    )
    ls -l SOURCES
    rpmbuild -ba --define "_topdir $PWD" gamecore.spec
' _ "$version"

cp "$top"/RPMS/*/gamecore-[0-9]*.rpm "$top"/RPMS/*/gamecore-ui-[0-9]*.rpm "$top"/SRPMS/*.src.rpm "$out/"
echo "== rpmlint"
rpmlint "$out"/*.rpm || true
ls -l "$out"
