# Wave 11 daily menubar ports

These three standalone Rust process packages target macOS on Apple Silicon. Their separate source pins record the Raycast revision, Store ID, command modes and inspected asset hashes for each queue row. Each package carries its original extension icon and upstream notice.

| Row | Port | Normal workflow | Remaining differences and verification limits |
| --- | --- | --- | --- |
| 289 | Flow Timer | Eleven no-view commands control the installed Flow app using its AppleScript dictionary. Start accepts a title or the command's default title. Phase changes confirm before skipping two sessions. Flow owns timer and session persistence. | Command feedback uses Tezbar's no-view result. The fixture verifies generated AppleScript and argument handling. Live Flow automation and its macOS permission prompt were outside the fixture run. |
| 296 | Menubar Weather | Coordinates or macOS address geocoding feed Open-Meteo. The menu displays current conditions and seven days of forecasts and can copy values. The worker persists the most recent valid forecast for the same location and units, restores its lease before fetching, and retries failures in the background. | The default icon style uses condition glyphs. The SF Symbols style uses rasterized pinned icons. An invalid address prompts correction. Live address geocoding and provider calls were outside the fixture run. |
| 341 | Menubar Calendar | The tray shows the local month, upcoming events and reminders. Its configuration view searches and enables or disables native calendar and reminder sources. Reminder completion and confirmed deletion use EventKit. Preferences and the tray lease survive worker restart. | The native menu adapts the original icon treatments and modifier-click interactions into labels and submenus. The fixture covers selection, links, permission-unavailable UI and reminder mutations. Live EventKit permission prompts, Calendar and Reminders data, and desktop click-through were outside the fixture run. |

Both tray workers retain durable beta.24 leases before fetching data and support removal from their menus. Network fetches happen outside the tray synchronization lock. Calendar source selections store only disabled source identifiers. Event titles and reminder contents stay in memory.

The Calendar worker embeds its EventKit usage descriptions. The published beta.24 app bundle lacks the Reminders usage description, so macOS permission attribution for the installed worker remains unverified.

## Evidence

- The exact imported production archives and trusted manifests are in [packages](packages). [SHA256SUMS](packages/SHA256SUMS) covers the three archives.
- [Beta.24 import receipt](evidence/beta24-macos-import.json) records the published host digest, package and executable checksums, and installed command metadata. The parent validator used a fresh profile for each import.
- [Protocol report](evidence/protocol-summary.json) records the separate Apple Silicon fixture builds. The JSONL transcripts in [evidence](evidence) use a synthetic host, a weather server bound to loopback, and disposable profiles. Production archives omit the fixture hooks.
- The current [Menubar Weather import receipt](parent-acceptance/beta24-macos-import.json) and [protocol transcript](parent-acceptance/weather.jsonl) cover the corrected Extension Settings request.
- The current [Flow Timer import receipt](verified-flow-calendar/beta24-macos-import.json) and [protocol transcript](verified-flow-calendar/flow-protocol.jsonl) cover rejection of a phase change during confirmation.

Build on the Apple Silicon validation machine with Rust 1.98.1 and Cargo's offline, locked, single-job mode. Use `/tmp/tezbar-300-cargo` as the target directory, `CARGO_INCREMENTAL=0`, and `lockf -k /tmp/tezbar-300-cargo.lock` for Cargo. Save the fixture binaries from `cargo build --offline --locked -j1 --bins --features protocol-fixtures` and pass their directory and the parent queue CSV to `tests/protocol.py`. Build again without the feature for `tests/import_packages.py`, which takes the production binary directory and the parent `verify-macos-wave2.py` helper.
