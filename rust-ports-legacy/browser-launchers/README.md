# Browser launcher Rust ports

These three process packages target Tezbar beta.24 (`03cc540`). The [source pins](source-pins.json) record each Store ID, Raycast revision, and native package ID. The [Firefox](mozilla-firefox/extension.json), [Edge](microsoft-edge/extension.json), and [Brave](brave/extension.json) manifests preserve all 17 command names and modes. Bundle each manifest with its own `resources/` and the matching executable. The manifests are package templates with empty artifact inventories.

| Store identity | Windows and macOS | macOS only |
| --- | --- | --- |
| Mozilla Firefox | `new-tab`, `search-history`, `search-bookmarks` | |
| Microsoft Edge | `new-tab`, `search-history`, `search-bookmarks` | `search-tab`, `copy-active-tab-url`, `search-collections`, `search-workspace` |
| Brave | `new-tab`, `open-new-window`, `open-new-incognito-window`, `search-history`, `search-bookmarks`, `search-bookmark-folders` | `search-tab` |

Firefox opens typed addresses, searches with the chosen engine, suggests recently visited pages, and lets users edit URLs from bookmarks or history in the search bar. The pinned Windows new-window action is available on Windows. The Firefox Profile Directory preference lets users select a profile directly when the default browser-variant suffix or the configured suffix does not match.

Edge New Tab searches Google and shows history from profiles in the selected build. On macOS it also shows and switches to existing tabs. Collections show saved item links. Workspaces can be launched and their share links copied. Collections and Workspaces retain the pinned macOS scope. Brave can open every web link in a bookmark folder and open individual results in a new or private window. The Chromium profile selector persists the selected profile per build. Explicit profile opens may create a browser window.

Live tab enumeration and activation use fixed Apple Events through macOS Automation and require permission for the selected browser. Brave's pinned Windows live tab command requires the Raycast Browser Extension bridge, which beta.24 does not expose. The Brave tab picker supports switching and copying URLs. Optional page favicon extraction, bookmarklet execution, moving or closing live tabs, deduplication, and Raycast Quick Link actions are outside this port. Standard launch commands resolve the browser using beta.24's application catalog and, on Windows, known executable locations. Brave has a custom executable preference. Windows launch flags require a resolvable executable and an Explorer desktop session. The Windows adapter uses Explorer's desktop automation object to launch outside the extension job. [Microsoft Explorer launch pattern](https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643%2F)

## Profile data

- Firefox checks the documented Firefox `Profiles` root under Roaming AppData on Windows or Library/Application Support on macOS, or the profile directory set in extension settings. Only `places.sqlite` and its WAL are read.
- Brave reads the chosen channel's `BraveSoftware/Brave-Browser*` directory under macOS Application Support or Windows Local AppData. On Windows the User Data Directory preference can point to a custom installation.
- Edge reads the selected build's data directory under macOS Application Support or Windows Local AppData, or the explicit Edge User Data Directory. On macOS, only the Collections and Workspaces commands read `Collections/collectionsSQLite` and its WAL or `Workspaces/WorkspacesCache`, respectively.
- Chromium data search reads profile names from `Local State` and reads `Bookmarks` or `History` and its WAL for the relevant command. Profile IDs are restricted to single directory names. Browser profile data stays local. Bookmarks and history display web URLs without embedded credentials. The port does not read cookies, login databases, or session files.

The SQLite readers query bounded temporary snapshots and leave the browser database and WAL untouched. Snapshot reads may need a refresh if the browser updates its database during the copy. Bookmark folders can open up to the first 128 compatible links, subject to the Windows command-line size limit.

## Local verification

From the repository root, reuse the productivity Cargo target directory on Windows:

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path rust-ports-wave5/productivity/target).Path
cargo build --offline --locked -j1 --manifest-path rust-ports-wave5/browser-launchers/Cargo.toml
cargo test --offline --locked -j1 --manifest-path rust-ports-wave5/browser-launchers/Cargo.toml
python rust-ports-wave5/browser-launchers/tests/test_protocol.py
```

The tests use disposable SQLite, WAL and JSON profiles, synthetic application records, and mocked beta.24 host effects. They cover source pins, process command inventories, launch argument construction, profile switching, filtering, Firefox URL editing, and the Edge collection and workspace file formats. Live browser launches, Apple Events permissions, and packaged beta.24 imports require separate verification.
