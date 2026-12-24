#!/bin/bash
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
repo="$(cd "$here/../.." && pwd)"
host="${1:?Pass the published beta.24 Tezbar executable}"
cd "$here"

export PATH="/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH"
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_STRIP=none CARGO_PROFILE_RELEASE_STRIP=none
mkdir -p evidence packages
cargo fmt --check
{
    uname -m
    rustc -Vv
    cargo -V
} > evidence/toolchain.txt
flock /tmp/tezbar-300-cargo.lock cargo test --locked --offline -j1 2>&1 | tee evidence/rust-test.log
flock /tmp/tezbar-300-cargo.lock cargo build --release --locked --offline -j1 --bins 2>&1 | tee evidence/rust-release-build.log
binaries="$CARGO_TARGET_DIR/release"
python3 "$repo/rust-ports-wave1/parent-validation/verify-port-binaries.py" "$host" evidence/beta24-macos-import.json \
    --archive-dir packages \
    --port renaming "$binaries/renaming" \
    --port compress-pdf "$binaries/compress-pdf" \
    --port shell-history "$binaries/shell-history" | tee evidence/import.log
python3 -u tests/test_protocol.py --host "$host" --archives packages \
    --receipt evidence/beta24-macos-import.json 2>&1 | tee evidence/installed-jsonl.log
(cd packages && shasum -a 256 ./*.zip) > evidence/SHA256SUMS
