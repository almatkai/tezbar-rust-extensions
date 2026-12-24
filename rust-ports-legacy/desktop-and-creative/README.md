# Desktop and creative Rust ports for Tezbar beta.24

Each slug has a schema 3 process manifest and the original Store icon. The four executables use protocol 1 and SDK revision `413d0cc6923023d14188315ba405b40b49f68fd1`. [Store identities, revisions, command modes, and SHA-256 pins](source-pins.json)

| Port | Commands | Platforms |
| --- | --- | --- |
| Meme Generator | `generateMeme` (view), `generateMemeMemegen` (view) | macOS, Windows |
| Crypto Portfolio Tracker | `add-ethereum-address` (no-view), `portfolio` (view) | macOS, Windows |
| Recents | `recents`, `recentApplications`, `recentDocuments`, `recentDownloads`, `recentFolders` (all view) | macOS |
| Google Chrome Profiles | `index` (view), `move-current-tab` (view), `open-profile` (no-view) | macOS |

## Behavior and gaps

- **Meme Generator** browses and filters both template catalogs, edits each caption in the launcher and supports case switching, preview, URL copy, and image copy. Memegen previews update as captions change. Imgflip captioning and preview use the user's masked Imgflip username and password preferences. The Imgflip preview is explicit to avoid submitting every partial caption. The pinned upstream Imgflip source includes a shared account. Its digest is recorded, and the file is omitted from the source snapshot. Raycast AI tools and the alternate form editor are outside the launcher port.
- **Crypto Portfolio Tracker** validates Ethereum addresses including EIP-55, persists named and deduplicated watches, and imports earlier Tezbar portfolio data using the existing migration paths and wallet file format. Portfolio rows open individual ETH and USD details using PublicNode with LlamaRPC fallback and CoinGecko quotes. Copy, refresh and confirmed removal are available from the view. The pinned source provides individual wallet valuations. An aggregate quote, other chains, ENS resolution and ERC-20 balances are outside this implementation.
- **Recents** uses macOS Spotlight indexed last-used timestamps for the five scopes. Results support the pinned limit, folder exclusion, kind filtering, search, paging, open, reveal, Finder Info, clipboard file/name/path, paste, Quick Links and confirmed Finder Trash. macOS indexing and permissions affect visibility. Metadata work is bounded to 4,000 candidates and 15 seconds per pass. Quick Look and the Open With chooser are absent. Finder effects and Spotlight indexing need desktop verification.
- **Google Chrome Profiles** reads the selected Chromium variant’s `Local State` and per-profile `Bookmarks`. Users can search, sort, hide or unhide profiles, switch windows, open a tab/window or bookmark, and move the active HTTP(S) tab. Moving checks the source tab identity and URL and confirms the destination before closing the source. The move opens the page in the destination profile, so page state and navigation history do not transfer. The macOS Accessibility and Automation grants govern profile switching. Profile deletion, Raycast-generated deeplinks and native Quick Link generation for profile context are absent. `open-profile` accepts optional launcher arguments for the existing profile directory, action, and URL as a beta.24 entry point for the pinned context command. Chrome History databases are outside the port.

## Local verification

From this directory, use local Cargo with one job. The Cargo profiles set debug information and incremental compilation off. On Windows, set `RUSTFLAGS=-C link-arg=/DEBUG:NONE` to suppress linker PDBs.

```text
cargo test --offline --locked -j1 --features fixtures
cargo build --offline --locked -j1 --features fixtures
python -B tests/protocol.py target/debug
cargo build --offline --locked -j1
python -B tests/protocol.py target/debug --package-only
python -B package.py x86_64-pc-windows-msvc target/debug
```

The protocol suite uses synthetic loopback JSON and image responses, disposable Spotlight and Chrome profile fixtures, a stand-in active tab, filesystem operations inside the fixture root, and mocked reverse clipboard, Finder and navigation calls. The default build excludes fixture routing. Windows builds of the two macOS-only commands are protocol test drivers. Package them for macOS after a native build. Desktop execution and package import are tracked separately from JSONL compatibility.

[Windows verification receipt](verification.json) records the four default and fixture executable hashes and the two local package inventories. Recents and Chrome Profiles also passed Apple Silicon builds, executable fixture tests, default-build checks with a disposable home directory, and import through the released beta.24 host. The Recents fixture verifies both responses to the beta.24 Trash prompt. The Chrome fixture verifies that refreshing a view has no desktop effects and that a bookmark symlink outside the selected profile is rejected. Live Finder and Chrome automation, alternate browsers, and performance on large Spotlight queries remain unverified. [Apple Silicon import and test receipt](beta24-macos-import.json)
