# Search and reference Rust ports

Four independent native process packages for Tezbar beta.24 (`03cc540`). Each package has a schema-3 manifest and a same-named executable. The executables share a protocol adapter and use the Rust SDK at `413d0cc6923023d14188315ba405b40b49f68fd1`, which supports the beta host's scoped launch and Quick Link methods. The [source pins](source-pins.json) record the Raycast commit, store ID, and command modes for each package.

| Package | Native commands | Behavior covered by fixtures |
| --- | --- | --- |
| Wikipedia | `search-page`, `open-page`, `random-page`, `featured-page` | Language selection, list and grid, deduplicated results, article reader, language links and back navigation, recent articles, browser and clipboard actions, random and date-based featured articles |
| Google Maps Search | `travelHome`, `travelTo`, `quickSearchMaps`, `find` | Encoded Maps URLs, four travel modes, current/home/custom origin, selected text and clipboard fallback, open and copy actions, persistent search history |
| Folder Search | `search`, `move` | Folder-only search, pinned folders, browse and return, open/reveal/copy and Quick Link actions, native file moves with collision preflight and no-overwrite rename |
| Cheatsheets | `show-cheatsheets` | Devhints catalog filtering and pagination, search and Markdown reading, frontmatter/Jekyll cleanup, fenced table rendering, browser action |

## Run on Windows

From this directory, using the workspace's pinned Rust toolchain and warmed Cargo cache:

```powershell
cargo build --offline --locked -j1
python tests/test_protocol.py
```

The default profile disables debug information and incremental compilation. The four Windows binaries are under `target/debug`. The protocol suite drives those binaries over stdin/stdout, checks all four queue pins, uses synthetic directories and clipboard/selection replies, and serves Wikipedia and Devhints responses on a numeric loopback address. Local build outputs are ignored. The manifest files are package templates with empty `artifacts` and `files` maps. An installable ZIP needs a target inventory and executable checksum.

## Port behavior and verification limits

- Wikipedia reads article text from MediaWiki HTML and provides in-reader language navigation for the picker languages. Raycast AI citation tooling, full metadata, and thumbnail previews are outside this port. Random and featured requests use the selected Wikipedia edition. The extension reports an unavailable featured article if the edition supplies none.
- Maps records history when the user opens a search and makes Home Address optional for commands that can work without it. It encodes address and search parameters individually so characters such as ampersands stay inside the value.
- Folder Search walks an explicit root that defaults to the home directory. The port uses the platform file manager for open and reveal, with a maximum of 250 displayed matches. The pinned macOS version's Spotlight scopes, Finder window/tab controls, AppleScript plugins, Open With picker, and Trash action are outside the port. Moving uses the native OS file move and reports failures such as unsupported cross-volume moves. The Windows verification exercised moves only within synthetic directories on one volume.
- Cheatsheets fetches the upstream catalog once per command session and keeps the list searchable in pages of 70.
- Beta.24's runtime capability allowlist includes `host.window.launchCommand` and `host.quicklinks.create`. The schema file at the same commit predates those two entries, so validating the templates against that static enum requires those entries.
- Verification covers the beta.24 process contract with a fake host. Live services, app import, installed desktop UI, and macOS execution remain unverified.
