#!/bin/bash
# Installs the Arch packages in a fresh container (archlinux, cachyos/cachyos), checks them
# and removes them again.
#
#   verify-arch.sh DIR-WITH-PACKAGES VERSION
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"
dir=$(realpath "$1")
version=$2

grep -E '^(NAME|ID)=' /etc/os-release
# pacman on CachyOS cuts install scripts and hooks off from the network and refuses to run
# them where it may not do that, as in an unprivileged container ("could not isolate the
# network"). gamecore.install is to run here, so that part of the sandbox is switched off for
# this test where pacman has the switch.
sandbox=()
if pacman --help -U | grep -q -- --disable-sandbox-network; then
    sandbox=(--disable-sandbox-network)
fi
pacman -Syu --noconfirm "${sandbox[@]}"
echo "== vercmp: the pre-release sorts before the release"
test "$(vercmp 0.1.0alpha.1-1 0.1.0-1)" = -1
test "$(vercmp 0.1.0beta.3-1 0.1.0-1)" = -1
test "$(vercmp 0.1.0-1 0.2.0-1)" = -1
test "$(vercmp 0.2.0-1 0.2.1-1)" = -1
test "$(vercmp 0.2.1-1 0.2.2-1)" = -1
test "$(vercmp 0.2.2-1 0.2.3-1)" = -1
test "$(vercmp 0.2.3-1 0.2.4-1)" = -1
test "$(vercmp 0.2.4-1 0.3.0-1)" = -1
pacman -U --noconfirm "${sandbox[@]}" "$dir"/gamecore-[0-9]*.pkg.tar.zst "$dir"/gamecore-ui-[0-9]*.pkg.tar.zst
echo "== dependencies"
pacman -Qi gamecore gamecore-ui | grep -E '^(Name|Version|Depends On|Optional Deps)'
echo "== backup files"
pacman -Qii gamecore | grep -A2 '^Backup Files'

verify_installed "$version"
# read from the package: the archlinux image keeps /usr/share/doc out (NoExtract in pacman.conf)
mkdir -p /tmp/package
bsdtar -xf "$(ls "$dir"/gamecore-[0-9]*.pkg.tar.zst)" -C /tmp/package usr/share/doc/gamecore
verify_docs /tmp/package/usr/share/doc/gamecore
rm -rf /tmp/package
echo "== licence files"
ls -l /usr/share/licenses/gamecore /usr/share/licenses/gamecore-ui
for package in gamecore gamecore-ui; do
    test -s "/usr/share/licenses/$package/LICENSE"
    grep -q "linked into $package\$" "/usr/share/licenses/$package/THIRD-PARTY-LICENSES"
done

pacman -Rns --noconfirm "${sandbox[@]}" gamecore-ui gamecore
verify_removed "$(realpath "$here/../..")"
