# Search and browser native ports for Tezbar beta.24

The four schema-3 process packages use the Rust SDK at `413d0cc6923023d14188315ba405b40b49f68fd1`. [Source pins](source-pins.json) identify the exact Store listings, upstream revisions, and ordinary command modes. Each package carries the pinned artwork and Raycast MIT license. The upstream source snapshots are provided for comparison.

| Assigned row | Package | Ordinary commands |
| --- | --- | --- |
| 351 | DuckDuckGo Search | `index` (view) |
| 355 | Urban Dictionary Search | `index` (view) |
| 361 | Open Link in Specific Browser | `open-link-in-specific-browser` (view), `open-link-from-menubar` (menu bar), `open-selected-link` (no view) |
| 368 | Universal Website Search | `search-any-site` (view) |

## Parity and limits

- **DuckDuckGo Search** offers the pinned DuckDuckGo suggestions endpoint, built-in bangs, open and copy actions, and history with the default-on `rememberSearchHistory` preference. History lives in this extension's SDK data directory and retains up to 60 unique searches after a successful open. Provider errors leave the typed search available. The pinned source's static resolver treats normal input as a DuckDuckGo query, including URLs. This port follows that resolver. Remote favicons and Raycast history migration are omitted.
- **Urban Dictionary Search** takes the optional `query` argument, loads autocomplete previews and definition details, and includes examples, bounded term links, votes, author and date. The date uses the provider's date prefix. Details cap at 12 entries, preserve original result order, and use beta.24's list detail surface. Browser and clipboard actions use the selected term. Raycast's localized date formatting and shortcuts are omitted.
- **Open Link in Specific Browser** implements the three pinned modes using Tezbar's installed-app inventory, scoped tray callbacks and host open calls. The grid/list, columns, inset and engine preferences retain their original values. The package exposes the preference definitions at extension scope for beta.24. Native grid rendering controls the actual inset. The picker and tray recognize common browser names or macOS bundle IDs, which limits discovery relative to Raycast's URL-handler registry. The picker attempts host selection and then clipboard. Tezbar's selection service reads the focused application, so the picker can fall back to clipboard when the launcher owns focus. The default-browser command uses selection alone. App identity and availability are rechecked before opening. Local ranking uses successful open counts, with hide, unhide and reset actions. Foreground-tab detection, default-browser badges and settings, Quick Look, MenubarX's custom scheme, and custom handler discovery are omitted. The Windows adaptation uses the host tray and its installed classic browser shortcuts.
- **Universal Website Search** supports both pinned suggestion providers, no suggestions, opt-in clipboard prefill, optional DDG bang stripping for suggestions, direct web URL opening, and add/edit/delete/default-site management. Provider errors leave the typed search available. Template replacement uses the first `{}` in an HTTP or HTTPS path, query, or fragment and preserves the original origin. The saved-sites list is scoped to the extension and capped at 80 entries. Raycast saved-site migration, remote favicons, and less common named HTML entities in DDG suggestions are omitted.

Provider requests use fixed HTTPS services, a five-second deadline, a 256 KiB body limit, and redirects disabled. The protocol fixtures override the provider origin with an explicit numeric loopback HTTP address. The test suite supplies synthetic selection, clipboard, confirmation, installed app and shell replies.

Open Link in Specific Browser adds Windows support to the pinned macOS extension. The Windows verification covers its clipboard picker, installed-browser shortcuts, tray, and no-view selection path through synthetic beta.24 host replies.

## Windows verification

Run from this directory with the repository's pinned Rust toolchain and warmed shared cache.

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path ../../rust-ports-wave4/search-reference/target).Path
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:PYTHONUTF8 = '1'
cargo build --offline --locked -j1 --bins
python tests/test_protocol.py

$env:PYTHONDONTWRITEBYTECODE = '1'
$hostExe = Join-Path $env:TEMP 'tezbar-beta24-port-import/tezbar.exe'
$bins = Join-Path $env:CARGO_TARGET_DIR 'debug'
$ports = @()
foreach ($slug in @('duck-duck-go-search', 'urban-dictionary', 'open-link-in-specific-browser', 'any-website-search')) {
    $ports += @('--port', $slug, (Join-Path $bins "$slug.exe"))
}
python ../../rust-ports-wave1/parent-validation/verify-port-binaries.py $hostExe beta24-windows-imports.json --archive-dir packages @ports
```

[Protocol results](beta24-windows-protocol.txt) cover the fixture sessions. The [import receipt](beta24-windows-imports.json) records the released host, archive and installed executable hashes and command metadata. The [ZIP checksums](packages/SHA256SUMS) cover the retained Windows packages. Import uses disposable profiles. Live providers, desktop UI interactions, and macOS build, import and runtime remain unverified.
