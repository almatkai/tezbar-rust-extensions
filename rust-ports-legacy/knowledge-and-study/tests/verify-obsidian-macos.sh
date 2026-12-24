#!/bin/bash
set -euo pipefail
test "$#" = 1
test "$(uname -m)" = arm64
host="$1"
version=$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$(dirname "$host")/../Info.plist")
test "$version" = 0.3.0-beta.24
host_hash=$(shasum -a 256 "$host")
test "${host_hash%% *}" = f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804

export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:/usr/bin:/bin
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cd "$(dirname "$0")/.."
export proof=obsidian-bookmarks/verification
mkdir -p "$proof"
workers=$(mktemp -d "${TMPDIR:-/tmp}/tezbar-obsidian-workers.XXXXXX")
trap 'rm -r "$workers"' EXIT
mkdir "$workers/fixture" "$workers/production"
export workers

flock /tmp/tezbar-300-cargo.lock /bin/bash -euo pipefail <<'BUILD'
cargo test --locked --offline -j1 --bin obsidian-bookmarks --features fixture 2>&1 | tee "$proof/rust-tests.log"
{
    cargo build --locked --offline -j1 --bin obsidian-bookmarks --features fixture
    cp "$CARGO_TARGET_DIR/debug/obsidian-bookmarks" "$workers/fixture/obsidian-bookmarks"
    cargo build --locked --offline -j1 --bin obsidian-bookmarks
    cp "$CARGO_TARGET_DIR/debug/obsidian-bookmarks" "$workers/production/obsidian-bookmarks"
} 2>&1 | tee "$proof/build.log"
BUILD

python3 -B tests/obsidian_bookmarks.py "$workers/fixture/obsidian-bookmarks" "$proof/binary-fixture.json"
python3 -B ../../rust-ports-wave1/parent-validation/verify-port-binaries.py \
    "$host" "$proof/beta24-macos-import.json" --archive-dir "$proof/packages" \
    --port obsidian-bookmarks "$workers/production/obsidian-bookmarks"
