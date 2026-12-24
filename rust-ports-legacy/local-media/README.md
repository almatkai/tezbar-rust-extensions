# Tezbar local media ports

This standalone Rust workspace contains four process extensions. The [source pins](source-pins.json) record their Store identities, pinned commits, ordinary command modes, and the SHA-256 digests of the upstream files inspected. The source manifests and compatibility checks use the pinned commits, including Flush DNS at `18750b5bc7fe87eb76991e86f0cda47200daa48f`. Each extension directory contains a process manifest and the icon from its pinned commit.

| Extension | Supported workflow |
| --- | --- |
| QR Code Scanner | `index` captures a region or searches all displays, decodes normal and inverted QR codes, and copies the first result. The user may copy it again or open a web or mail URL. Automatic opening is opt-in. Windows uses the negotiated capture API, with active-display capture on older hosts. macOS uses `screencapture`, which needs Screen Recording permission. The silence preference applies to macOS. QR payloads use UTF-8 with Shift JIS fallback. |
| Flush DNS | `index` confirms the operation and runs Windows `ipconfig /flushdns` or the pinned macOS 11+ directory-cache and mDNSResponder operations. Windows uses the current process token. macOS checks both commands through noninteractive `sudo` before running them and requires preconfigured privileges. A failure after the first command is reported as an incomplete flush. |
| Battery Health | `index` reads AppleSmartBattery and system profiler on macOS and uses Windows CIM battery classes on Windows. The view refreshes on demand. Missing telemetry is labeled unavailable. On Windows, charge and health use the first active WMI battery. Percentage and estimated runtime from Win32_Battery are shown only when it reports one battery. |
| Media Converter | `convert`, `edit`, `history`, `inspect`, `merge`, `presets`, and `queue` operate on local files. Configure an installed FFmpeg binary with FFprobe beside it, or put both on PATH. Encoder availability depends on the FFmpeg build. Outputs use collision-safe filenames and the input folder by default. |

## Media workflow

- Convert images, audio, or video with optional trim and metadata removal. Convert video to a palette-based GIF. Pick files, use Finder or Explorer selection, or enter one absolute path per line.
- Merge audio files or re-encode video clips with matching dimensions and consistent audio presence. Video with variable stream layouts and files with mismatched dimensions require preparation before merging.
- Edit with resize, crop, speed, frame rate, mute, audio extraction, loudness normalization, or subtitle removal. Resize takes `width:height` and crop takes `width:height:x:y`.
- Inspect container, streams, codecs, resolution, bitrate, and embedded tags. History stores recent successful jobs for reruns. Presets store output format, quality, and metadata choices.
- Add a conversion to the persistent queue from Convert Media. Open Conversion Queue and run pending jobs. Keep it open to continue processing. Change pending job order, cancel a running job, and retry interrupted or failed jobs from that view.

The upstream FFmpeg installer, HEIC export, streamed inputs, target-size encoding, subtitle burn-in, live percentage and ETA, standalone AI tools, and the full advanced encoder controls are outside this port. Each FFmpeg encode has a 100-second execution limit.

## Verification

Use an existing compatible target directory to avoid rebuilding shared dependencies. The dev and test profiles disable debuginfo and incremental compilation. On MSVC, the build script passes `/DEBUG:NONE` when linking the extension binaries and tests.

```powershell
$env:TEZBAR_PORT_TEST_FFMPEG = '<absolute path to ffmpeg.exe next to ffprobe.exe>'
$env:TEZBAR_REQUIRE_MEDIA_TESTS = '1'
cargo test --offline --locked -j1 --features fixture-system
cargo test --offline --locked -j1
cargo build --offline --locked -j1
```

The tests launch the extension binaries over the beta.24 protocol-1 JSONL interface. They exercise synthetic QR screenshots, confirmation and clipboard replies, synthetic battery reports, and FFmpeg conversion, inspection, merge, edit, history, preset, and queue actions. The `fixture-system` feature substitutes fixture-only OS adapters for DNS and battery. Use the default build for packaging. Its DNS protocol test sends a cancel response.

Windows x64 is the verification host. macOS capture, DNS permissions, and battery hardware still need platform verification. Windows desktop capture and live battery hardware were also outside the fixture run. No package import is implied by these standalone checks.
