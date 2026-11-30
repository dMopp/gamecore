#!/bin/bash
# Installs the RPMs in a fresh Fedora container (fedora:45, fedora:44), checks them and
# removes them again.
#
#   verify-rpm.sh DIR-WITH-PACKAGES VERSION
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"
dir=$(realpath "$1")
version=$2

grep -E '^(NAME|VERSION_ID)=' /etc/os-release
arch=$(uname -m)
# Fedora's container images install no documentation (tsflags=nodocs); a system does
dnf -y --setopt=tsflags= install "$dir"/gamecore-[0-9]*."$arch".rpm "$dir"/gamecore-ui-[0-9]*."$arch".rpm
echo "== dependencies"
rpm -q --requires gamecore | grep -v '^rpmlib'
rpm -q --recommends gamecore
rpm -q --requires gamecore-ui | grep -v '^rpmlib'
echo "== configuration files"
rpm -qc gamecore

verify_installed "$version"
verify_docs /usr/share/doc/gamecore
echo "== licence files"
ls -l /usr/share/licenses/gamecore /usr/share/licenses/gamecore-ui
for package in gamecore gamecore-ui; do
    test -s "/usr/share/licenses/$package/LICENSE"
    grep -q "linked into $package\$" "/usr/share/licenses/$package/THIRD-PARTY-LICENSES"
done

dnf -y remove gamecore gamecore-ui
verify_removed "$(realpath "$here/../..")"
