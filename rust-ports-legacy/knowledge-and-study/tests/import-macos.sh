#!/bin/sh
set -eu
test "$#" = 1
cd "$(dirname "$0")/.."
mkdir -p proof packages
host="$1"
version=$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$(dirname "$host")/../Info.plist")
test "$version" = 0.3.0-beta.24
python3 ../../rust-ports-wave1/parent-validation/verify-port-binaries.py \
    "$host" proof/beta24-macos-import.json --archive-dir packages \
    --port zotero binaries/production/zotero \
    --port obsidian-bookmarks binaries/production/obsidian-bookmarks \
    --port anki binaries/production/anki
