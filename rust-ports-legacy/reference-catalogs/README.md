# Reference catalogs for Tezbar beta.24

| Extension | Queue Row | Apple Silicon fixture coverage | Remaining differences |
| --- | --- | --- | --- |
| Amazon Search | 233 | Marketplace autocomplete (all 24 Amazon TLDs), deduplicated query suggestion, HTTP 500 fallback, recent search persistence (max 7), remove item, and confirmed clear history | Interactive desktop UI remains unverified. |
| Mac App Store Search | 261 | iTunes Mac Software search, result metadata, URL scheme validation, Open in App Store, Copy ID, Copy URL, Open Author Page, empty and HTTP error states | Pinned upstream is macOS-only; interactive desktop UI remains unverified. |
| Lucide Icons Search | 274 | Public `/api/icon-nodes`, `/api/tags`, `/api/categories` catalog fetch + 24h store cache, safe SVG sanitization, 8-column paginated Grid (`80` per page), color dropdown (`List.Dropdown`), keyword/tag search, `primaryAction` and `pascalCaseName` preferences, Copy Name/SVG/Component, Paste SVG, Open In Browser | The optional upstream Raycast AI search lies outside the port. Interactive desktop UI remains unverified. |

Each port was compiled and verified on Apple Silicon (`aarch64-apple-darwin`) with serial Cargo (`-j1`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`):
- `cargo test --locked -j1` (6 Rust unit tests passed) and `cargo test --locked -j1 --features fixture-network` (6 Rust unit tests passed).
- `tests/check_protocol.py` against `--features fixture-network --bins` passed all pin/identity checks and executable JSONL + local HTTP fixture suites across all 3 binaries.
- Production binaries (`cargo build --locked -j1 --bins`) passed fresh-profile `0.3.0-beta.24` local ZIP import via `rust-ports-wave1/parent-validation/verify-port-binaries.py` with retained archives in `packages/`.

[Store pins](source-pins.json) · [Apple Silicon import receipt](beta24-macos-import.json)

Amazon Search and Lucide Icons Search also passed unit tests, executable workflows, and beta.24 ZIP import on Windows x64. [Windows import receipt](beta24-windows-import.json)

Lucide Icons Search uses the public Lucide catalog and includes the Lucide ISC and Feather MIT notices. The default Apple Silicon binary loaded the live catalog and found `arrow-right`. Preview and export rebuild SVGs from validated catalog nodes, including when the catalog is loaded from disk. The first launch after updating refreshes the earlier cache format. [Icon notices](lucide-icons/licenses/LUCIDE-LICENSE)
