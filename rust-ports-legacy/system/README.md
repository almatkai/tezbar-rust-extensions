# Wave 1 system extensions

Three standalone Rust packages target Tezbar beta.24 (`03cc540`) using the protocol-1 process SDK. Each package has a V3 manifest and a `SOURCE.json` containing its Raycast store ID, upstream license, and exact source commit from the queue.

| Extension | Upstream commit | Implemented commands |
| --- | --- | --- |
| Pomodoro | `480c8790efdca370fda96f8f95bc914604e362d5` | Timer controls, statistics, and a menu bar countdown |
| System Monitor | `86a5e3dc08b9e9c30a9ef9c78228701ef375f3d6` | Live system overview and a menu bar summary |
| Downloads Manager | `18750b5bc7fe87eb76991e86f0cda47200daa48f` | Search downloads, open/copy/paste/reveal/delete latest, and toggle the deletion mode |

Pomodoro stores absolute deadlines and paused time in extension-owned state. Completed focus sessions count toward the long break threshold and appear in all-time, daily UTC, and rolling seven-day UTC statistics. The next interval starts on demand. The menu bar opens the timer and stats commands. Both menu bar commands use the host's durable background lease and expose a remove action.

System Monitor reports aggregate CPU, memory and swap, per-volume capacity, sampled network rates, uptime, and battery or temperature where hardware APIs provide values. The background summary refreshes CPU, memory and disk without launching system tools.

Downloads Manager scans one configured folder, skips symlinks and Windows reparse points, and searches filenames case-insensitively. Actions resolve against the listing snapshot. Deletion confirms with the host, then checks the entry again before using Trash or deleting a regular file permanently. Clipboard actions target regular files. The upstream `addTime` preference uses last access time, following the pinned implementation.

## Remaining upstream coverage

- Pomodoro Slack commands, Do Not Disturb, completion notifications and rewards, and Raycast tool registration.
- System Monitor process lists, detailed hardware and disk telemetry, fan and SMART data, configurable menu templates, and AI tools.
- Downloads Manager text previews, grid layout, folder clipboard actions, permanent folder deletion, and Raycast tool registration.

## Local validation

From the Tezbar root, run the standalone package tests and build with one Cargo job, then run the process smoke harness.

```powershell
cargo test --manifest-path rust-ports-wave1/system/Cargo.toml --workspace --locked -j 1
cargo build --manifest-path rust-ports-wave1/system/Cargo.toml --workspace --locked -j 1
python rust-ports-wave1/system/smoke.py
```

The smoke harness executes each real binary over JSONL and checks its command list against the manifest. It uses an in-process host responder for desktop and tray calls. It supplies a synthetic Downloads folder, tests cancelled and confirmed deletion, and rejects a file changed while the confirmation is open. A System Monitor run reads live aggregate system counters.

The three manifests passed the V3 schema at `03cc540`. All four Rust unit tests and all three executable smoke checks passed on Windows x64. macOS and Tezbar desktop UI verification remain pending.

`pnpm typecheck` passed. The repository Vitest run reported 709 passed, 12 failed, 3 skipped, and a worker timeout. A focused rerun of the five affected files reported 199 passed, 4 failed, and 1 skipped. The remaining failures were three PowerShell clipboard subprocess timeouts in `desktop-runtime.test.ts` and a timeout in the legacy extension runner's background menu capacity test.
