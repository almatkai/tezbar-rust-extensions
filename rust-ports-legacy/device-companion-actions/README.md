# Device companion actions for Tezbar beta.24

The three Rust process extensions target macOS on Apple Silicon. Their manifests preserve all 13 ordinary command names and modes, launcher IDs, and Store replacement IDs. The source pins record the Store command UUIDs and exact upstream file hashes. The packages include the original extension icons and Raycast MIT attribution. [Source pins](source-pins.json)

| Queue row | Native behavior | Interactive limits |
| --- | --- | --- |
| 194 · QuickTime Recording | The three no-view commands ask QuickTime Player to start the explicitly selected movie, screen, or audio recording using its AppleScript dictionary. App discovery and launcher dismissal precede the automation, which has a 15-second process deadline. | macOS handles Automation, camera, microphone, and screen recording permissions. A successful return confirms dispatch to QuickTime. Capture behavior and permission prompts need interactive review. [Apple automation guide](https://support.apple.com/en-asia/guide/quicktime-player/qtp797f6599f/mac) |
| 40 · Warp | New Tab, New Window, Finder selection, an absolute-path form, and a searchable local config list dispatch encoded URIs to Stable or Preview. Selected files resolve to their parent folders, duplicate directories collapse, and each request accepts up to eight Finder items. | The scope covers macOS Finder, an explicit local directory path, and bounded config discovery under the selected release's home folder. The pinned Raycast extension also has Path Finder and Windows support, recursive search roots, config editing and reordering, and Quicklinks. The legacy config reader accepts simple top-level YAML names. Live Finder and Warp behavior need interactive review. [Warp URI scheme](https://docs.warp.dev/terminal/more-features/uri-scheme/) |
| 269 · Keyboard Brightness | Toggle remembers the previous nonzero level in the extension profile. Increase and decrease use ten-point steps, Set accepts a whole percentage, and the durable tray offers read, increase, decrease, toggle, and removal. | Add **Keyboard Brightness** to the macOS menu bar. The automation uses Accessibility and System Events to find a uniquely identified keyboard slider, then reads it back after a write. It reports failure on absent, ambiguous, or unreadable controls. The English label or corresponding AX identifier must be exposed, and the slider must use a 0–1 value. The tray level refreshes on explicit reads or app adjustments. Hardware, permissions, and localization need interactive review. [Apple keyboard backlight guide](https://support.apple.com/en-sa/guide/mac-help/-mchlp2265/mac) |

## Verification

[Beta.24 import receipt](beta24-macos-import.json) · [Imported packages](packages) · [JSONL and build logs](verification)

The verifier pins the executable from the released Apple Silicon Tezbar beta.24 by SHA-256. It uses Rust 1.98.1 and holds the shared `/tmp/tezbar-300-cargo.lock` across locked offline single-job builds, fixture execution, and packaging. Each production ZIP is imported into a disposable Tezbar profile. The verifier compares its archive and worker hashes, validates command metadata, and exercises JSONL against the installed executable. The traces record synthetic requests and effects.

The beta.24 CLI import response reports `Tezbar` as author and returns remote icon URLs. The installed manifests retain the pinned upstream author and repository, and the installed icons, notices, and licenses match the archive bytes.

QuickTime fixture traces cover all three recording dispatches. The production and installed traces test missing-app and rejected-window-dismissal paths. Warp fixtures, production workers, and installed workers use synthetic local files and a mocked Tezbar desktop for Finder selection and URI opens. Keyboard fixtures cover invalid input, unavailable hardware, toggle restore, step bounds, and menu lifecycle. The production and installed traces stop at rejected window dismissal. The verifier compiles both macOS automation scripts without executing them.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 tests/verify_macos.py \
  /path/to/Tezbar.app/Contents/MacOS/tezbar \
  --cargo /path/to/1.98.1-aarch64-apple-darwin/bin/cargo
```
