#!/bin/sh
set -eu
test "$(uname -m)" = arm64
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:/usr/bin:/bin
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cd "$(dirname "$0")/.."
mkdir -p binaries/fixture binaries/production proof
flock /tmp/tezbar-300-cargo.lock /bin/sh -eu <<'BUILD'
cargo build --locked --offline -j1 --bins --features fixture
for port in zotero obsidian-bookmarks anki; do
    cp "$CARGO_TARGET_DIR/debug/$port" "binaries/fixture/$port"
done
cargo build --locked --offline -j1 --bins
for port in zotero obsidian-bookmarks anki; do
    cp "$CARGO_TARGET_DIR/debug/$port" "binaries/production/$port"
done
BUILD
