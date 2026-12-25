#!/bin/sh
# Prepares a Debian or Ubuntu container for building GameCore and for its tests: compiler,
# GTK4 and libadwaita, and a Rust of at least 1.92 - on Debian 13 from trixie-backports,
# where the release itself has 1.85.
#
#   setup-debian.sh [test]     test: also clippy, rustfmt, weston and a session bus for the UI smoke test
set -eu
export DEBIAN_FRONTEND=noninteractive
. /etc/os-release

from=
if [ "${VERSION_CODENAME:-}" = trixie ]; then
    echo 'deb http://deb.debian.org/debian trixie-backports main' \
        > /etc/apt/sources.list.d/backports.list
    from='-t trixie-backports'
fi
apt-get update
apt-get install -y --no-install-recommends \
    build-essential ca-certificates debhelper desktop-file-utils lintian pkgconf \
    libgtk-4-dev libadwaita-1-dev
# shellcheck disable=SC2086
apt-get install -y --no-install-recommends $from cargo rustc
if [ "${1:-}" = test ]; then
    # shellcheck disable=SC2086
    apt-get install -y --no-install-recommends $from rust-clippy rustfmt
    apt-get install -y --no-install-recommends weston dbus-daemon libglib2.0-bin
fi
rustc --version
cargo --version
