#!/bin/sh
# What every push is checked with: formatting, clippy without warnings and the tests of both
# programs, then that the packaging files name the version the programs have, that
# packaging/aur is what packaging/arch makes, and that the changelog is in order. `cargo test`
# also checks the links of the documentation (tests/documentation.rs).
# Run from the top of the source tree, e.g. in debian:13 after setup-debian.sh test.
set -eu

# Both ways a build can be made: as released (no features), and with the A/B measurement, which
# is built in only with the feature `measure` (planned for 0.1.0-beta.2).
echo "== daemon"
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
echo "== daemon, feature measure"
cargo clippy --all-targets --locked --features measure -- -D warnings
cargo test --locked --features measure

echo "== window"
(
    cd ui
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked
    echo "== window, feature measure"
    cargo clippy --all-targets --locked --features measure -- -D warnings
    cargo test --locked --features measure
)

echo "== versions"
sh packaging/ci/check-versions.sh

echo "== AUR package"
sh packaging/update-aur.sh --check

echo "== changelog"
sh packaging/ci/test-changelog.sh
sh packaging/ci/changelog.sh check
