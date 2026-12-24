# Discovery extensions for Tezbar beta.24

Tezbar beta.24 masks Docker Hub credential fields in the UI and stores their values in local extension preferences. The exchanged repository API token stays in worker memory. Token edits open Docker Hub settings in the browser.

Three standalone Rust process extensions for Windows x64. The [source pins](source-pins.json) record the original store IDs, commits, manifest hashes, and command modes. All nine upstream commands retain their original IDs and `view` mode.

| Queue row | Extension and source revision | Verified workflows |
| --- | --- | --- |
| 305 | [Product Hunt](https://github.com/raycast/extensions/tree/480c8790efdca370fda96f8f95bc914604e362d5/extensions/producthunt) | `frontpage` searches the public Atom feed. An optional user-owned developer token enables the official GraphQL featured list for the current Pacific day and enriched product details. Both paths support browser and clipboard actions. |
| 330 | [Docker Hub](https://github.com/raycast/extensions/tree/18750b5bc7fe87eb76991e86f0cda47200daa48f/extensions/dockerhub) | `search-image`, `search-repository`, `search-extension`, `search-plugin`, and `manage-access-token` cover catalog search, repository and tag browsing, details, URL and pull-command copy, and read-only token metadata. The repository command exchanges the user-entered Docker ID and PAT for a session token. The token command uses a separately supplied account bearer and links to the official settings page for edits. |
| 259 | [Cursor Directory](https://github.com/raycast/extensions/tree/8d846393b506d23c5d9ebae29bb35e3dc7653829/extensions/cursor-directory) | `index` searches the pinned all/popular API paths and optionally includes Markdown rules from a configured directory. `youtube` searches all 13 pinned video records, bundled under the upstream MIT license. `projects` searches Git projects under an explicitly configured root and sends the selected directory to Cursor or copies its path. |

Product Hunt's public feed describes recent launches. The optional developer token enables the featured list and additional metadata. Docker Hub public catalog commands and Cursor Directory require no account preferences. Provider requests prohibit redirects and use deadlines and response-size limits. The extension processes keep bounded catalogs and action tables in memory. Remote detail text is rendered without loading embedded media. Local files are read only inside the configured Cursor projects or rules directories.

## Windows verification

The [import receipt](beta24-windows-import.json) records the beta.24 host SHA-256, archive and executable SHA-256 values, and the command inventory read from each installed executable. The retained ZIPs use the default build.

- [Product Hunt ZIP](packages/producthunt-x86_64-pc-windows-msvc.zip)
- [Docker Hub ZIP](packages/dockerhub-x86_64-pc-windows-msvc.zip)
- [Cursor Directory ZIP](packages/cursor-directory-x86_64-pc-windows-msvc.zip)

From this directory, using the existing shared Cargo cache:

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path ../../rust-ports-wave4/search-reference/target).Path
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:RUSTFLAGS = '-C link-arg=/DEBUG:NONE'
$bins = Join-Path $env:CARGO_TARGET_DIR debug

cargo test --offline --locked -j1 --features fixture-network
cargo build --offline --locked -j1 --features fixture-network --bins
python tests/test_protocol.py $bins fixture
cargo test --offline --locked -j1
cargo build --offline --locked -j1 --bins
python tests/test_protocol.py $bins production
python ../../rust-ports-wave1/parent-validation/verify-port-binaries.py `
  "$env:TEMP/tezbar-beta24-port-import/tezbar.exe" beta24-windows-import.json `
  --archive-dir packages --port producthunt "$bins/producthunt.exe" `
  --port dockerhub "$bins/dockerhub.exe" --port cursor-directory "$bins/cursor-directory.exe"
```

## Verification and parity limits

- Product Hunt's feed and Docker Hub's image catalog responded in the default-executable smoke. Authenticated flows used synthetic credentials against loopback. Product Hunt uses a manual token preference and omits Raycast OAuth, AI tools, and image galleries.
- Docker Hub token writes go through the official browser settings. The port also omits repository deletion, local Docker socket actions, and Docker Desktop installation.
- Cursor Directory's pinned rules endpoints returned HTTP 429 from this machine. Loopback fixtures covered both catalog paths, rule details and copy, and the fallback to an explicitly configured local rule directory. The port leaves rule application, export and starring to manual workflows. Opening a project relies on the Cursor URL handler.
- The ZIP imports checked the released Windows host and the installed executable metadata. Interactive desktop use and macOS remain unverified.
