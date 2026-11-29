#!/bin/sh
# Runs test.sh as an unprivileged user on a copy of the source tree. A container job is root,
# and two tests of the daemon expect not to be (see as_builder in lib.sh).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
. "$here/lib.sh"

rm -rf /tmp/gamecore-src
cp -r "$here/../.." /tmp/gamecore-src
rm -rf /tmp/gamecore-src/target /tmp/gamecore-src/ui/target
as_builder /tmp/gamecore-src sh packaging/ci/test.sh
