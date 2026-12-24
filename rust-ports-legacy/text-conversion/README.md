# Text conversion ports

| Queue row | Port | Windows beta.24 | Apple Silicon beta.24 |
| --- | --- | --- | --- |
| 329 | Type Snob | Default binary passed the JSONL fixtures and beta.24 import | Default binary passed the JSONL fixtures and beta.24 import |
| 364 | Encoding Tools | Default binary passed the portable JSONL fixtures. The manifest is macOS-only. | Default binary passed the JSONL fixtures and beta.24 import. Live Finder clipboard behavior remains unverified. |

[source-pins.json](source-pins.json) records the queue revisions. Both manifests match the pinned command IDs, modes, and empty preferences and use the process SDK at rev 413d0cc6923023d14188315ba405b40b49f68fd1. The packages carry the upstream assets, Raycast MIT terms, and locked Rust dependency notices.

## Workflows

- **Type Snob** uses the complete pinned catalog of 96 entries. The launcher dispatches typed searches to the extension and shows section filtering, character examples, and HTML entity details. Each displayed row binds its own character copy, paste, HTML entity copy, and rich copy actions. Rich copy sends the catalog character and entity in the text and HTML clipboard formats. Search Selected Text temporarily gives focus back to the previous application, asks the host for the selection, and reopens the view with at most 1,024 UTF-8 bytes of selected text.
- **Encoding Tools** exposes the seven no-view clipboard commands from the pin. It prioritizes copied Finder files over clipboard text, hashes raw bytes for MD5 and SHA, and uses cost-10 $2a$ bcrypt with the pinned UTF-8 text conversion. Base64 decode accepts canonical padded Base64 with LF wrapping and valid UTF-8 output. beta.24 exposes the clipboard's file-presence bit. The macOS binary uses a fixed /usr/bin/osascript command to resolve the first Finder file URL. The port rejects directories and caps copied files at 64 MiB and clipboard output at the beta.24 host's 1 MiB text limit.

## Windows verification

Run from this directory using the existing shared target.

~~~powershell
$env:CARGO_TARGET_DIR = (Resolve-Path '../../rust-ports-wave4/search-reference/target').Path
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:PYTHONDONTWRITEBYTECODE = '1'

cargo build --locked --offline -j1 --bins
cargo test --locked --offline -j1
python tests/test_protocol.py "$env:CARGO_TARGET_DIR/debug"
python ../../rust-ports-wave1/parent-validation/verify-port-binaries.py "$env:TEMP/tezbar-beta24-port-import/tezbar.exe" beta24-windows-import.json --archive-dir packages --port type-snob "$env:CARGO_TARGET_DIR/debug/type-snob.exe"
~~~

The Rust tests exercised file bytes, directory and symlink rejection, and bcrypt verification. The JSONL fixtures used synthetic clipboard and selection replies. Each released-host import ran in a fresh profile and verified the installed executable digest and command metadata. Desktop clipboard, foreground selection, and paste paths remain unverified. [Windows import](beta24-windows-import.json) · [Apple Silicon imports](beta24-macos-import.json)
