#!/bin/sh
set -eu
test "$(uname -m)" = arm64
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:/usr/bin:/bin
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_STRIP=none CARGO_INCREMENTAL=0
cd "$(dirname "$0")/.."
cargo fmt --all --check
if [ "$#" -eq 0 ]; then
    set -- snippetslab logseq anybox screen-studio
fi
flock /tmp/tezbar-300-cargo.lock sh -eu -c '
    for name do cargo build --locked --offline -j1 --bin "$name"; done
    mkdir -p binaries
    for name do
        cp "$CARGO_TARGET_DIR/debug/$name" "binaries/$name"
    done
' sh "$@"
