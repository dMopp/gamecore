#!/bin/sh
# What every push is checked with: formatting, clippy without warnings and the tests of both
# programs, then that the packaging files name the version the programs have.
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
