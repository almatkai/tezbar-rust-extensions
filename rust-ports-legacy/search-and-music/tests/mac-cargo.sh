#!/bin/sh
set -eu
test "$(uname -m)" = arm64
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cd "$(dirname "$0")/.."

# Keep copies of both variants before releasing the shared target directory.
flock /tmp/tezbar-300-cargo.lock sh -eu <<'BUILD'
copy_workers() {
    mkdir -p "$1"
    for worker in kagi-search youtube-search idonthavespotify; do
        cp "$CARGO_TARGET_DIR/debug/$worker" "$1/"
    done
}
cargo build --locked --offline -j1 --bins --features protocol-fixtures
copy_workers fixture-bin
cargo test --locked --offline -j1 -- --test-threads=1
cargo build --locked --offline -j1 --bins --no-default-features
copy_workers production-bin
BUILD
