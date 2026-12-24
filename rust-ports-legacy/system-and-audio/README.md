# System and audio ports

These schema 3 Rust workers use extension SDK revision `413d0cc6923023d14188315ba405b40b49f68fd1`. The manifests preserve the Store UUIDs and launcher IDs. The retained upstream files were checked against both commits and their hashes are recorded in the [source pins](source-pins.json).

| Queue row | Extension | Ordinary commands |
| --- | --- | --- |
| 283 | System Information by Visual-Studio-Coder | `index` (view) |
| 302 | Toggle Audio Input (Microphone) by Quentin23Soleil | `mute-menu-bar` (macOS menu bar), `toggle-mute` and `set-level` (no-view on macOS and Windows) |

System Information shows hardware, storage, OS, IPv4 interfaces, and up to 2,048 process rows. The process list exposes clipboard actions and only offers Quit where it captured a process identity. Quit requires an affirmative confirmation and a fresh identity check. Windows checks the start time and executable name through the same handle used to request termination. macOS checks the kernel start time and process name before sending SIGTERM. A PID can still be reused between that check and the signal, and a successful signal confirms acceptance by the kernel rather than process exit. The upstream Raycast AI tools are outside the ordinary command surface.

The microphone worker changes the default capture input after a confirmation, checks the device and current level again, and verifies the result before persisting the restore level. The port rounds fractional input to whole percentages. macOS uses the system input-volume AppleScript commands and checks the default Core Audio device around the operation. A device switch during the AppleScript call remains possible. Windows uses Core Audio endpoint volume. The macOS menu remembers its hide and tint settings, refreshes every five minutes while retained, and refreshes after a worker-initiated change. Menu restoration acknowledges startup and retries transient lease, device, or tray failures every five seconds. Both menu settings actions open the beta.24 Extensions settings tab.

## Apple Silicon verification

Both genuine default workers passed local ZIP import into separately created disposable profiles on released Tezbar 0.3.0-beta.24. The [import receipt](beta24-macos-import.json) records the released host hash, the package and installed binary hashes, and the installed command IDs.

- [System Information ZIP](packages/system-information-aarch64-apple-darwin.zip)
- [Toggle Audio Input ZIP](packages/mute-microphone-aarch64-apple-darwin.zip)

The [JSONL suite](tests/test_protocol.py) verifies pinned metadata, read-only system data, host acknowledgments, declined and cancelled actions, stale process identity, simulated audio failures, previous level restoration, and the macOS menu lifecycle. The test suite checks fixture protocol versions before simulating termination or microphone writes. The default worker smoke test reads a live system snapshot without logging its data and rejects invalid audio input before touching the device. A synthetic host handles clipboard, settings, confirmation, and tray calls. The released host import checks package installation and executable metadata. Desktop rendering and real tray interaction were outside that import check.

Run on Apple Silicon from this directory with the beta.24 executable available in `TEZBAR_BETA24_HOST`.

```sh
export CARGO_TARGET_DIR=/tmp/tezbar-300-cargo
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_STRIP=none CARGO_PROFILE_TEST_STRIP=none
cargo build --locked --offline -j1 --bins --features fixture
python3 tests/test_protocol.py "$CARGO_TARGET_DIR/debug"
cargo build --locked --offline -j1 --bins
python3 tests/test_protocol.py "$CARGO_TARGET_DIR/debug" --default
PYTHONDONTWRITEBYTECODE=1 python3 ../../rust-ports-wave1/parent-validation/verify-port-binaries.py \
  "$TEZBAR_BETA24_HOST" beta24-macos-import.json --archive-dir packages \
  --port system-information "$CARGO_TARGET_DIR/debug/system-information" \
  --port mute-microphone "$CARGO_TARGET_DIR/debug/mute-microphone"
```

## Windows x64 verification

The Windows default workers passed the read-only system and microphone validation smoke tests. Both ZIPs also passed local import into separate disposable profiles using the released Windows beta.24 executable. The [Windows import receipt](beta24-windows-import.json) records the corresponding hashes and command checks.

- [System Information ZIP](packages/system-information-x86_64-pc-windows-msvc.zip)
- [Toggle Audio Input ZIP](packages/mute-microphone-x86_64-pc-windows-msvc.zip)
