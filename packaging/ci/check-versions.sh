#!/bin/sh
# The version is written down in five places; they must agree. Run from the top of the tree.
set -eu

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
ui=$(sed -n 's/^version = "\(.*\)"$/\1/p' ui/Cargo.toml | head -n 1)
arch=$(sed -n 's/^_pkgver=//p' packaging/arch/PKGBUILD)
rpm=$(sed -n 's/^%global upstream_version //p' packaging/rpm/gamecore.spec)
rpm_tag=$(sed -n 's/^Version: *//p' packaging/rpm/gamecore.spec)
deb=$(sed -n '1s/^gamecore (\(.*\)-[^-]*).*/\1/p' packaging/deb/debian/changelog)
tilde=$(printf '%s' "$version" | sed 's/-/~/')

fail=0
check() {
    if [ "$2" != "$3" ]; then
        echo "$1 says $2, expected $3" >&2
        fail=1
    fi
}
check ui/Cargo.toml "$ui" "$version"
check packaging/arch/PKGBUILD "$arch" "$version"
check "packaging/rpm/gamecore.spec (upstream_version)" "$rpm" "$version"
check "packaging/rpm/gamecore.spec (Version)" "$rpm_tag" "$tilde"
check packaging/deb/debian/changelog "$deb" "$tilde"
[ "$fail" = 0 ] && echo "all name version $version"
exit "$fail"
