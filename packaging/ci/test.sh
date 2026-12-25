#!/bin/sh
# What every push is checked with: formatting, clippy without warnings and the tests of both
# programs, then that the packaging files name the version the programs have, that
# packaging/aur is what packaging/arch makes, and that the changelog is in order. `cargo test`
# also checks the links of the documentation (tests/documentation.rs).
# Run from the top of the source tree, e.g. in debian:13 after setup-debian.sh test.
set -eu

# Both ways a build can be made: as released (default features, the A/B measurement among them),
# and without the feature `measure` (`--no-default-features`), which leaves the measurement out.
echo "== daemon"
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
echo "== daemon, without the feature measure"
cargo clippy --all-targets --locked --no-default-features -- -D warnings
cargo test --locked --no-default-features

# The last build above was without `measure`; the window is tested against the daemon as released
# (ui/tests/real_daemon.rs, which passes without looking when GAMECORE_BIN is not set).
cargo build --locked
GAMECORE_BIN="${CARGO_TARGET_DIR:-$PWD/target}/debug/gamecore"
export GAMECORE_BIN
[ -x "$GAMECORE_BIN" ]

echo "== window"
(
    cd ui
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked
    echo "== window, without the feature measure"
    cargo clippy --all-targets --locked --no-default-features -- -D warnings
    cargo test --locked --no-default-features
)

echo "== versions"
sh packaging/ci/check-versions.sh

echo "== AUR package"
sh packaging/update-aur.sh --check

echo "== changelog"
sh packaging/ci/test-changelog.sh
sh packaging/ci/changelog.sh check
