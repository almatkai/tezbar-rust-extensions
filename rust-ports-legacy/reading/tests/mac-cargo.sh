#!/bin/sh
set -eu
test "$(uname -m)" = arm64
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:/usr/bin:/bin
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo
cd "$(dirname "$0")/.."
if [ ! -f Cargo.lock ]; then
    flock /tmp/tezbar-300-cargo.lock cargo generate-lockfile --offline
fi
exec flock /tmp/tezbar-300-cargo.lock cargo "$@" --locked --offline -j1
