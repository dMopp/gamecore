#!/bin/sh
# Runs on this machine what .github/workflows/ does, in the same containers with the same
# scripts (podman or docker).
#
#   packaging/ci/local.sh tarball [REF]         target/dist/gamecore-VERSION.tar.gz (git archive)
#   packaging/ci/local.sh build arch|rpm|deb    packages into target/dist/<format>/
#   packaging/ci/local.sh verify arch|rpm|deb [IMAGE]
#                                               install, check and remove them in a fresh container
#   packaging/ci/local.sh test                  what ci.yml runs on every push
#   packaging/ci/local.sh aur                   packaging/aur as the AUR serves it: build
#                                               (namcap), then install, check, remove
#
# The images are those of release.yml; `verify` takes another one of the same family, e.g.
#   packaging/ci/local.sh verify arch docker.io/cachyos/cachyos:latest
#   packaging/ci/local.sh verify deb docker.io/library/ubuntu:26.04
# DIST=dir uses another directory than target/dist, ENGINE=docker another container engine.
set -eu

cd "$(dirname "$0")/../.."
dist=${DIST:-target/dist}
engine=${ENGINE:-podman}

# shellcheck disable=SC2034  # the three are picked by name below
image_arch=docker.io/library/archlinux:latest
# shellcheck disable=SC2034
image_rpm=registry.fedoraproject.org/fedora:45
# shellcheck disable=SC2034
image_deb=docker.io/library/debian:13

what="$*"
trap 'echo "== local.sh $what: finished with status $?"' EXIT

tarball() {
    set -- "$dist"/gamecore-*.tar.gz
    [ -f "$1" ] && [ $# -eq 1 ] || {
        echo "expected exactly one $dist/gamecore-VERSION.tar.gz; make it with: local.sh tarball" >&2
        exit 1
    }
    basename "$1"
}

in_container() {
    image=$1
    shift
    file=$(tarball)
    version=${file#gamecore-}
    version=${version%.tar.gz}
    mkdir -p "$dist"
    # the scripts come out of the tarball, as in release.yml: what is checked is what is released
    "$engine" run --rm -v "$(realpath "$dist"):/dist" "$image" bash -ec "
        tar -xf /dist/$file -C /tmp
        cd /tmp/gamecore-$version/packaging/ci
        $*"
}

case ${1:-} in
    tarball)
        ref=${2:-HEAD}
        version=$(git show "$ref:Cargo.toml" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
        mkdir -p "$dist"
        rm -f "$dist"/gamecore-*.tar.gz
        git archive --prefix="gamecore-$version/" -o "$dist/gamecore-$version.tar.gz" "$ref"
        ls -l "$dist/gamecore-$version.tar.gz"
        ;;
    build)
        format=${2:?arch, rpm or deb}
        eval "image=\$image_$format"
        in_container "$image" "./build-$format.sh /dist/\$(basename /dist/gamecore-*.tar.gz) /dist/$format"
        ;;
    verify)
        format=${2:?arch, rpm or deb}
        eval "image=\${3:-\$image_$format}"
        in_container "$image" "./verify-$format.sh /dist/$format $(tarball | sed 's/^gamecore-//; s/\.tar\.gz$//')"
        ;;
    aur)
        # built from the tag's tarball on GitHub, then installed in a fresh container
        version=$(sed -n 's/^_pkgver=//p' packaging/aur/PKGBUILD)
        mkdir -p "$dist"
        rm -rf "$dist/aur"
        "$engine" run --rm -v "$PWD:/src:ro" -v "$(realpath "$dist"):/dist" "$image_arch" \
            bash /src/packaging/ci/build-aur.sh /src/packaging/aur /dist/aur
        "$engine" run --rm -v "$PWD:/src:ro" -v "$(realpath "$dist"):/dist" "$image_arch" \
            bash /src/packaging/ci/verify-arch.sh /dist/aur "$version"
        ;;
    test)
        "$engine" run --rm -v "$PWD:/src:ro" "$image_deb" bash -ec '
            sh /src/packaging/ci/setup-debian.sh test
            sh /src/packaging/ci/test-unprivileged.sh'
        ;;
    *)
        sed -n '2,/^set -/{/^set -/d;s/^# \{0,1\}//;p}' "$0"
        exit 2
        ;;
esac
