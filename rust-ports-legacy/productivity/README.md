# Productivity Rust ports

These four Tezbar process extensions target beta.24 (`03cc540`). [Source pins](source-pins.json) records the exact Raycast revisions, Store IDs, native IDs, and command modes from the wave-1 queue. The manifests preserve all 36 command names and modes.

| Extension | Command coverage | Portability and differences |
| --- | --- | --- |
| Convert 3D Models | `convert` with 14 format rows and preference switches, plus `quickConvertSTL`, `quickConvertOBJ`, and `quickConvertSTP`. | Uses the reused Rust port and a user-installed FreeCAD with its Python interpreter on Windows or macOS. Configure the FreeCAD path, select files through the platform file manager, and save results beside the originals, in Downloads, or on the Desktop. Path Finder integration is absent. Format support depends on FreeCAD, especially the experimental formats. |
| Image Modification | All 12 commands. Horizontal and vertical flip, rotate, convert, resize, scale, pad, apply filter, optimize, create image, strip EXIF, and remove background. | The Rust image engine encodes BMP, EXR, GIF, ICO, JPEG, PBM, PNG, TGA, TIFF, and lossless WebP. macOS can also ask its installed `sips` for additional formats, subject to OS codec support. Selection uses Tezbar's file manager or image clipboard. The port has seven filters and nine generators with preset dimensions. It uses edge-connected color removal for simple backgrounds. Core Image filters and previews, ML subject masks, SVG workflows, animated image processing, and third-party file selectors have gaps. EXIF stripping re-encodes the raster. Windows multi-file clipboard output depends on the beta host's clipboard support. |
| Toothpick | All 19 commands. Connection manager, mapped device preview, device connect/disconnect/toggle/reconnect, refresh all, and four operations for each of three favorites. | The Windows adapter uses the pinned PowerShell helper, whose device controls depend on Windows Bluetooth and the available audio endpoints. macOS uses System Profiler and IOBluetooth AppleScript or the optional `blueutil` backend. Radio refresh on macOS requires `blueutil`. The mapped-device view preserves device names and simulated connection state. Raycast's branded icons, live polling, and model-specific battery presentation are outside the current port. |
| Browser Bookmarks | `index` with folder navigation, text and fuzzy search, domains, URL copy, browser open, refresh, and Quick Link creation. | Set absolute bookmark source paths separated by `|`. A source can be a Chromium Bookmarks file, a Firefox-family `places.sqlite`, a Safari `Bookmarks.plist`, a Netscape HTML export, or a directory containing those native files and immediate profile directories. The extension reads only configured paths. It supports an optional browser application path. Automatic browser and profile discovery, Arc-specific data, source-browser routing, active-tab replacement, and Raycast frecency are outside the port. HTML exports provide a flat list. |

## Local verification

From this directory:

```powershell
cargo build --offline --locked -j1
cargo build --offline --locked -j1 --manifest-path convert-3d-models/Cargo.toml
cargo test --offline --locked -j1 --manifest-path convert-3d-models/Cargo.toml
python tests/test_protocol.py
```

Both standalone Cargo projects disable dev debuginfo and incremental compilation. The test suite drives the normal executables through the beta.24 JSONL protocol and checks their `--protocol-info` against the manifests and queue. It uses disposable image files, bookmark exports and databases, synthetic Bluetooth devices, and mock FreeCAD modules. No real browser profile or connected device is needed. The [3D harness](convert-3d-models/scripts/process-qa.py) checks all format rows, Unicode paths, output destinations, collision handling, and partial batch failure.

The Windows executable tests exercise command behavior and the host request shapes. Live hardware, actual FreeCAD geometry, macOS execution, and packaged beta.24 import require separate verification. The manifests are package templates with empty artifact inventories. Bundle `convert-3d-models/resources` with the converter and `toothpick/resources` with Toothpick.

Convert 3D Models reuses the sibling Rust port with its [notices](convert-3d-models/NOTICE). Toothpick's platform scripts and mapped-device names derive from its pinned Raycast sources under the [Raycast MIT license](toothpick/resources/RAYCAST-MIT.txt). The Windows helper sets UTF-8 stdout for device names.
