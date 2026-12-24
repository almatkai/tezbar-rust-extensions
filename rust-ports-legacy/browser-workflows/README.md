# Browser workflows for Tezbar beta.24

All seven commands passed the Apple Silicon JSONL suite. Each default-feature arm64 worker also passed ZIP import into the released Tezbar 0.3.0-beta.24 executable using a fresh profile. The import checker verified the installed worker hash and command IDs. [Fixture results](fixture-evidence.json) · [Import receipt](beta24-macos-import.json) · [Archive hashes](packages/SHA256SUMS)

| Port | Commands and fixture coverage |
| --- | --- |
| Browser History (245) | `search-history` reads disposable Chromium, Firefox, Safari, and Orion databases. Coverage includes committed WAL entries, deduplication, hidden and non-web entries, browser ordering, unavailable profiles, refresh, and synthetic clipboard, settings, and open requests. |
| Browser Tabs (254) | `index` covers filtering and restoring the filter across worker restarts, active tab ordering, URL copy, web search, and synthetic switch and close requests. |
| Vivaldi (366) | `new-tab`, `new-window`, `search-tab`, `search-history`, and `search-bookmarks` cover synthetic tab and window effects, profile switching and persistence, per-profile history, nested bookmarks, and malformed metadata. |

Real browser access, macOS Automation permissions, live profile formats, and interactive GPUI rendering remain unverified. Browser Tabs declares Windows support, and its Windows UI Automation implementation awaits build and runtime verification. Browser Tabs uses literal matching and active-tab ordering. The upstream fuzzy ranking, setup UI, and favicon presentation are outside this port. Vivaldi uses text rows without the upstream favicon display.

Close Tab requires a stable scripting ID and checks the listed URL and title against the live tab. Browsers that only expose positions, including some Safari versions, still offer Switch to Tab. History search copies each enabled database and WAL into a disposable directory. Large profiles can slow searches, and a browser checkpoint during the copy can require a refresh.

## Reproduce on Apple Silicon

With Cargo and `flock` on PATH, run `sh tests/mac-cargo.sh` in a disposable copy of this directory. It uses the shared `/tmp/tezbar-300-cargo` target, a lock, and `--locked --offline -j1`. It copies the fixture and production workers into separate directories. The Mac's `rust-objcopy` reported a missing `libLLVM.dylib` when stripping debug info. Cargo still produced working arm64 binaries, and all three imports passed.

Run `python3 tests/test_protocol.py fixture-bin` from the repository copy, or pass `--wire` and `--queue` for the shared JSONL harness and queue when using a disposable copy. The suite requires fixture-enabled workers. To reproduce the import, run the repository's `rust-ports-wave1/parent-validation/verify-port-binaries.py` against the released beta.24 host using each port directory and its corresponding `production-bin` worker. The retained ZIPs contain the default-feature workers.
