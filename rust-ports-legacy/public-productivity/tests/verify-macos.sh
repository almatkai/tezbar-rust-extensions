#!/bin/sh
set -eu
if [ "$#" -ne 3 ]; then
    echo "Usage: $0 BETA24_EXECUTABLE QUEUE_CSV VERIFIER_DIRECTORY" >&2
    exit 2
fi
host=$1
queue=$2
verifier=$3
test "$(uname -m)" = arm64
test "$(shasum -a 256 "$host" | cut -d ' ' -f 1)" = f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH
cd "$(dirname "$0")/.."
python3 tests/dependency-licenses.py
for slug in wolfram-alpha cal-com-share-meeting-links github-gist; do
    cp -R licenses/. "$slug/licenses/"
done
for variant in fixture production; do
    python3 "$verifier/verify-port-binaries.py" \
        "$host" "evidence/beta24-$variant-import.json" --archive-dir "packages/$variant" \
        --port wolfram-alpha "$variant-bin/wolfram-alpha" \
        --port cal-com-share-meeting-links "$variant-bin/cal-com-share-meeting-links" \
        --port github-gist "$variant-bin/github-gist"
done
scratch=$(mktemp -d /tmp/tezbar-public-fixture-bins.XXXXXX)
trap 'rm -r "$scratch"' EXIT
for slug in wolfram-alpha cal-com-share-meeting-links github-gist; do
    unzip -p "packages/fixture/$slug-aarch64-apple-darwin.zip" "bin/$slug" > "$scratch/$slug"
    chmod 700 "$scratch/$slug"
done
python3 tests/test_protocol.py --queue "$queue" --binaries "$scratch"
(cd packages && shasum -a 256 fixture/*.zip production/*.zip > SHA256SUMS)
python3 tests/check_archives.py
