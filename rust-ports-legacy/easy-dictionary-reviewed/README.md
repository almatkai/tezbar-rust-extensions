# Easy Dictionary for Tezbar beta.24

Native Rust process extension (`com.tezbar.native.easydict`, protocol 1, schema version 3) ported from the pinned Raycast Store source [source-pin.json](source-pin.json).

## Pinned Commands

| Command | Mode | Launcher ID | Status |
| --- | --- | --- | --- |
| `easydict` (Search Word) | `view` | `extcmd:raycast.easydict:easydict` | Implemented |
| `manage-providers` (Manage Providers) | `view` | `extcmd:raycast.easydict:manage-providers` | Implemented |
| `favorites` (Favorite Words) | `view` | `extcmd:raycast.easydict:favorites` | Implemented |
| `ocr-language` (Select OCR Language) | `view` | `extcmd:raycast.easydict:ocr-language` | Partial (persists Windows OCR language tag locally; OCR capture/recognition is a gap) |
| `ocr` (OCR Translate) | `no-view` | `extcmd:raycast.easydict:ocr` | Partial/Unavailable (returns explicit no-view gap notice) |

## Capabilities & Features

- **48+ Language Catalog & Detection**: Full language catalog from upstream Easy Dictionary, conflict detection (`language1 == language2`), script/diacritic language detection, automatic target selection, and optional target language selector dropdown (`enableSelectTargetLanguage`).
- **Dictionary & Translation Providers**: Youdao Dictionary, Linguee Dictionary, Bing Translate, Google Translate, DeepL (explicit `deepLAuthKey`), DeepLX, Baidu (explicit `baiduAppId` / `baiduAppSecret`), Tencent (explicit `tencentSecretId` / `tencentSecretKey`), Volcano (explicit `volcanoAccessKeyId` / `volcanoAccessKeySecret`), and Caiyun (explicit `caiyunToken`).
- **Provider Management & AI Profiles**: Reorder built-in and AI providers, create/edit/duplicate/enable/disable/delete OpenAI-compatible AI profiles (including OpenAI, Gemini, DeepSeek, OpenRouter, SiliconFlow, Zhipu GLM, Kimi, Local Ollama presets), configure Tezbar Host AI (`host.ai.ask`), test connections, discover `/models`, and import legacy OpenAI/Gemini settings. Supports Plain Translation and AI-Generated Dictionary Entry modes.
- **Favorites & AnkiConnect**: Save offline dictionary/translation snapshots, browse/search saved words, copy individual or all favorites, clear favorites with confirmation, and export to Anki via AnkiConnect (`ankiConnectUrl`, `ankiDeckName`, `enableAutomaticAddFavoriteToAnki`).

## Known Gaps

1. **OCR Translate (`ocr`)**: Interactive region OCR capture and bundled OCR text recognition (macOS `recognizeText` / Windows WinRT `ocr.ps1`) are not implemented in this port (same-package `host.window.launchCommand` is available in protocol 1, while OCR capture and recognition remain unimplemented). The `ocr` command preserves its pinned launcher ID and `no-view` mode and returns an explicit gap message. `ocr-language` persists the Windows OCR language preference locally.
2. **Youdao Translate (`youdao-trans`)**: The obfuscated Youdao Web Translate AES endpoint is omitted; Youdao Dictionary (`dict.youdao.com/jsonapi`) handles supported word/phrase lookups.
3. **Apple Translate (`apple`)**: macOS Shortcut integration is unavailable on Windows and reports its gap clearly.
4. **Audio Pronunciation / TTS & Stroke Order**: `host.audio.play` requires pre-downloaded local audio files under `tempDir` and system TTS (`native-say`) is not bundled; stroke-order SVG pages are omitted.

## Build & Verification

Windows x64 passed 16 Rust tests, the executable JSONL fixtures, the production smoke test, and the released beta.24 importer. The transaction tests cover stale edits, cancellation during a failed metadata update, and a sync error after metadata was published. The Apple Silicon archive predates the transaction changes and needs a fresh build and import. The tests used simulated providers and disposable credential stores. [Windows import receipt](beta24-windows-import.json) · [Earlier Apple Silicon import receipt](beta24-macos-import.json)

Reuse the prebuilt `prompt-tools` target (or omit `CARGO_TARGET_DIR` for a standalone target) with PDBs and incremental disabled:

```powershell
$env:CARGO_TARGET_DIR = "C:\Users\me\Tezbar\rust-ports-wave6\prompt-tools\target"
$env:CARGO_INCREMENTAL = "0"
$env:RUSTFLAGS = "-C debuginfo=0 -C link-arg=/DEBUG:NONE"
cargo test --offline --locked -j1 --features fixture-network
cargo build --offline --locked -j1 --bins --features fixture-network
python tests/protocol.py "$env:CARGO_TARGET_DIR\debug\easydict.exe"
cargo build --offline --locked -j1 --bins
python tests/protocol.py "$env:CARGO_TARGET_DIR\debug\easydict.exe" --production-smoke
```
