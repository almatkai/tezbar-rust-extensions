# Dates and Paths Rust ports

These four independent protocol-1 executables target Tezbar beta.24 (`03cc540`). Each package directory contains its schema-3 manifest and icon. The empty `artifacts` and `files` maps are for the packaging step. The queue, native catalog, and beta.24 package import are owned by the parent task.

| Raycast Store identity | Native ID | Commands and modes | Desktop targets |
| --- | --- | --- | --- |
| [Unix Timestamp](https://www.raycast.com/destiner/unix-timestamp) | `com.tezbar.native.unix-timestamp` | `current-timestamp` no-view, `timestamp-to-date` view, `date-to-timestamp` view | macOS, Windows |
| [Timezone Converter](https://www.raycast.com/joao.mainka/raycast-timezone-converter) | `com.tezbar.native.raycast-timezone-converter` | `index` view | macOS, Windows |
| [Quick Calendar](https://www.raycast.com/fuksman/calendar) | `com.tezbar.native.calendar` | `index` view | macOS, Windows |
| [Copy Path](https://www.raycast.com/koinzhang/copy-path) | `com.tezbar.native.copy-path` | `copy-path` no-view | macOS |

[Source pins](source-pins.json) tie the manifests to the queue's four Store UUIDs and exact upstream revisions. [Asset pins](asset-pins.json) record the hashes for the icons and map PNGs fetched at those revisions. Timezone Converter uses its own package ID and therefore its own Tezbar data directory. Its Rust adapter and oracle derive from the documented Tezbar timezone port at `f48cf2ba27ed6e5c9bc94c694d8880861921b66d`. That port's MIT license, the Raycast repository MIT license, the SDK license and notice, and the CLDR and IANA licenses are in [licenses](licenses). Timezone arithmetic uses the locked IANA 2026a data and the reused CLDR 48 English short names.

## Local Windows verification

Run from the Tezbar root. The standalone Cargo workspace turns off debug information and incremental compilation for dev, test, and release profiles.

```powershell
cargo test --manifest-path rust-ports-wave5/dates-and-paths/Cargo.toml --locked --offline -j 1
```

Windows x64 passed 19 tests (8 unit, 5 real-binary JSONL, 4 timezone adapter, and 2 timezone oracle). The suites exercise the four real executables with a synthetic host over JSONL stdio, exact manifest identities, the two Unix Timestamp forms and current timestamp, the Quick Calendar month/year actions and copy, persistent timezone selection, and Copy Path's typed selection and write request. Calendar tests cover leap days and the Monday/Sunday year boundary. Timezone fixtures check 2,933 formatted instants and 288 custom-time conversions, including DST folds and gaps and fractional offsets. Copy Path tests use synthetic path, open-panel, and browser-title fixtures. Test host responses substitute for clipboard and OS selection calls. Copy Path's Windows executable tests the typed service contract and is excluded from the Windows manifest distribution.

The test executables for packaging inspection are `target/debug/unix-timestamp.exe`, `target/debug/raycast-timezone-converter.exe`, `target/debug/calendar.exe`, and `target/debug/copy-path.exe` relative to this directory. A local `cargo build --manifest-path rust-ports-wave5/dates-and-paths/Cargo.toml --release --locked -j 1` puts the same binary names in `target/release`; on macOS the names have no `.exe` suffix. Supplying `--target` adds the target triple before the profile directory.

## Desktop acceptance and gaps

- Unix Timestamp follows the pinned en-US date and relative-time formatting. Its local mode resolves civil times with the OS IANA zone and uses the earlier repeated hour or advances through a skipped hour. Chrono's upper civil-date range is narrower than JavaScript Date's extreme range.
- Timezone Converter accepts an ISO wall time and an IANA zone in its custom-time form. This substitutes for Raycast's date picker. Fractional offsets and offsets outside the upstream image set still convert and display their times. The details view explains when the map asset is unavailable.
- Quick Calendar uses brackets for month navigation and comma/period for year navigation because beta.24 reserves horizontal arrows in the Detail view. The preferences action opens the Extensions settings section.
- Copy Path uses beta.24's typed Finder selection with directory fallback. The Finder desktop, QSpace Pro, macOS Open panels, browser tabs, and document windows use macOS Automation or Accessibility where the application exposes the required attributes. These desktop paths require Mac acceptance. Firefox, Zen, Safari web apps, Arc previews, and editor active-file paths depend on exposed Accessibility data when scripting cannot provide the value. An unavailable browser tab reports an error instead of substituting another window or simulating a clipboard shortcut. Beta.24's process protocol does not offer a dynamic command subtitle, so `showLastCopy` remains in the manifest for preference compatibility. Success feedback uses the command result message.
