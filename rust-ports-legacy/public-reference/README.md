# Public reference ports

The pinned Raycast commands and modes are listed in [source-pins.json](source-pins.json). All six commands use Tezbar protocol 1 with native views. The ports use public data and require no accounts or API keys.

| Port | Commands | Setup and coverage |
| --- | --- | --- |
| Formula 1 (306) | `driver`, `constructor`, `schedule` | Jolpica provides current and historical standings, schedules, race results and qualifying results. The schedule uses UTC and honors its date and time format preferences. |
| Google Trends (359) | `daily`, `realtime` | Select a country in either view. Both commands use the same country-level Trending Now RSS feed. Daily preserves feed order and Realtime sorts by publication time. The language preference applies to outbound Google links. |
| Material Icons (363) | `index` | Search the bundled catalog in grid or list view across Filled, Outlined, Round, Sharp and Two Tone. Preview, copy and download actions fetch assets from Google. Downloads use the OS Downloads directory, falling back to extension data if that directory is unavailable. |

Google’s two legacy Trends API URLs returned HTTP 404 for the pinned US requests. The RSS feed returned 10 US entries during verification. Coverage is limited to the items and related articles Google publishes in that feed. Daily loses historical date groups and rankings. Realtime loses its separate set of up to 100 ranked stories, entity keywords and story share links. The port uses generated Explore links and has no image thumbnails.

The Material Icons binary embeds the checked-in 2,122-entry raw catalog. Comparing it with the current Google response by icon name matched families, icon names, versions, sizes, codepoints, supported-family fields, categories and tags. Only popularity counters differed. The ZIP carries the Raycast icon, MIT license, Google Apache 2.0 license and attribution notice. The catalog is embedded in the binary, and SVG/PNG assets come from Google at runtime. [Catalog endpoint](https://fonts.google.com/metadata/icons) · [Google licensing](https://developers.google.com/fonts/docs/material_icons#licensing) · [Upstream Apache 2.0 license](https://github.com/google/material-design-icons/blob/master/LICENSE)

## Build and verify

From this directory with Rust 1.98.1 and Python 3 on Apple Silicon:

```sh
cargo test --locked -j1
cargo build --locked -j1 --features fixture-network --bins
python3 tests/test_protocol.py target/debug
cargo build --locked -j1 --release --bins
python3 tests/test_protocol.py target/release --live-only
```

The live checks query Jolpica, Google Trends and Google’s Material Icons CDN. The separately compiled JSONL fixture workers use a local HTTP server, temporary directories and simulated clipboard, browser and reveal effects. Production builds exclude the fixture override.

The three Apple Silicon ZIPs in [packages](packages) passed the default ZIP import path in the supplied beta.24 executable using `rust-ports-wave1/parent-validation/verify-port-binaries.py`. The [import receipt](beta24-macos-import.json) records the host, archive and installed executable hashes and each installed command set. [SHA256SUMS](packages/SHA256SUMS) covers the retained ZIPs. Import verification used fresh temporary profiles. Windows binaries and interactive GUI behavior were outside this validation pass.
