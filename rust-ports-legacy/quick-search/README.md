# Quick Search for Tezbar beta.24

Quick Search opens Google Search, GitHub Search, a GitHub repository, or DeepL using the command's launch text, the selected text in the previous app, or the clipboard. Google Search and GitHub Search also open a valid HTTP or HTTPS URL directly. The repository command accepts GitHub paths and full `github.com` URLs. Text is capped at 8 KiB, and DeepL receives an encoded URL fragment. [Pinned source](source-pin.json)

Windows x64 passed both Rust tests, the four-command executable fixture, and the released beta.24 importer. The fixture uses synthetic text and simulated host responses. Live desktop focus restoration, clipboard and browser behavior, and macOS import remain unverified. The host can hide status feedback when a no-view command hides the launcher to get the selection. [Executable fixture](tests/check_protocol.py) · [Windows import receipt](beta24-windows-import.json)
