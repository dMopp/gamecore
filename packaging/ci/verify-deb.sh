#!/bin/bash
# Installs the Debian packages in a fresh container (debian:13, ubuntu:26.04, ubuntu:24.04),
# checks them and purges them again.
#
#   verify-deb.sh DIR-WITH-PACKAGES VERSION
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"
dir=$(realpath "$1")
version=$2
export DEBIAN_FRONTEND=noninteractive

grep -E '^(NAME|VERSION_ID)=' /etc/os-release
apt-get update
# copies outside the mounted directory: apt reads them as the user _apt
mkdir -p /tmp/debs
cp "$dir"/gamecore_*.deb "$dir"/gamecore-ui_*.deb /tmp/debs/
apt-get install -y --no-install-recommends /tmp/debs/*.deb
echo "== licence files"
# read from the packages themselves: Ubuntu's container images are set up to leave
# /usr/share/doc out when a package is installed
for package in gamecore gamecore-ui; do
    dpkg-deb --fsys-tarfile /tmp/debs/"$package"_*.deb > /tmp/debs/files.tar
    tar -xOf /tmp/debs/files.tar "./usr/share/doc/$package/copyright" > /tmp/debs/copyright
    grep -q '^License: Expat' /tmp/debs/copyright
    tar -xOf /tmp/debs/files.tar "./usr/share/doc/$package/THIRD-PARTY-LICENSES.gz" > /tmp/debs/third.gz
    gzip -dc /tmp/debs/third.gz > /tmp/debs/third
    grep -q "linked into $package\$" /tmp/debs/third
    echo "$package: copyright, THIRD-PARTY-LICENSES ($(wc -c < /tmp/debs/third) bytes)"
done
mkdir /tmp/debs/files
dpkg-deb --fsys-tarfile /tmp/debs/gamecore_*.deb | tar -x -C /tmp/debs/files ./usr/share/doc/gamecore
verify_docs /tmp/debs/files/usr/share/doc/gamecore changelog.gz
rm -rf /tmp/debs
echo "== dependencies"
dpkg-query -W -f='${Package} ${Version}\n  Depends: ${Depends}\n  Recommends: ${Recommends}\n' gamecore gamecore-ui
echo "== configuration files"
dpkg-query -W -f='${Conffiles}\n' gamecore

verify_installed "$version"
echo "== the administrators' group of this family"
getent group sudo
grep -q '^write_group = "sudo"' /etc/gamecore/config.toml

apt-get purge -y gamecore gamecore-ui
verify_removed "$(realpath "$here/../..")"
