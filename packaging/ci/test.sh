#!/bin/sh
# What every push is checked with: formatting, clippy without warnings and the tests of both
# programs, then that the packaging files name the version the programs have, that
# packaging/aur is what packaging/arch makes, and that the changelog is in order.
# Run from the top of the source tree, e.g. in debian:13 after setup-debian.sh test.
set -eu

echo "== daemon"
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked

echo "== window"
(
    cd ui
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked
)

echo "== versions"
sh packaging/ci/check-versions.sh

echo "== AUR package"
sh packaging/update-aur.sh --check

echo "== changelog"
sh packaging/ci/test-changelog.sh
sh packaging/ci/changelog.sh check
