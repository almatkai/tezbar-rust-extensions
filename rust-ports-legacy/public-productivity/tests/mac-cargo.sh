#!/bin/sh
set -eu
test "$(uname -m)" = arm64
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cd "$(dirname "$0")/.."
mkdir -p fixture-bin production-bin evidence
flock /tmp/tezbar-300-cargo.lock sh -eu <<'BUILD'
cargo test --locked --offline -j1 --all-features -- --test-threads=1 >evidence/rust-test.log 2>&1
cargo build --locked --offline -j1 --bins --features fixture >evidence/fixture-build.log 2>&1
for worker in wolfram-alpha cal-com-share-meeting-links github-gist; do
    cp "$CARGO_TARGET_DIR/debug/$worker" "fixture-bin/$worker"
done
cargo build --release --locked --offline -j1 --bins --no-default-features >evidence/production-build.log 2>&1
for worker in wolfram-alpha cal-com-share-meeting-links github-gist; do
    cp "$CARGO_TARGET_DIR/release/$worker" "production-bin/$worker"
done
BUILD
