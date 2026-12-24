# Gitmoji Search and Thesaurus for Tezbar beta.24

| Extension | Queue Row | Apple Silicon fixture coverage | Remaining differences / gaps |
| --- | --- | --- | --- |
| Gitmoji Search | 360 | The catalog request via loopback, fallback to bundled `gitmojis@3.15.0` (74 entries) on HTTP 500 with failure toast, exact name/code/description/subsequence search scoring, `copy` (`emoji`, `code`, `description-emoji`, `description-code`) and `action` (`paste`, `copy`) preferences, persistent frecency sorting across restart, `Reset Ranking`, and secondary copy/paste actions | Interactive GPUI desktop UI and the live `gitmoji.dev` endpoint remain unverified. |
| Thesaurus | 270 | `thesaurus` and `thesaurus-search-selected` commands, Merriam-Webster HTML parsing, spelling suggestions, an HTTP error view, a persistent word cache, synonym and antonym subviews, copy and browser actions, and selected-text success, empty, and error handling | Interactive GPUI desktop UI and live Merriam-Webster behavior remain unverified. Use the synonym and antonym subviews to copy words. |

Each port was compiled and verified on Apple Silicon (`aarch64-apple-darwin`) with serial Cargo (`-j1`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `--offline --locked`):
- `cargo test --offline --locked -j1` (7 Rust unit tests passed) and `cargo test --offline --locked -j1 --features fixture-network` (7 Rust unit tests passed).
- `tests/check_protocol.py --fixture-network` against `--features fixture-network --bins` passed all Store pin, command inventory, license/notice, and executable JSONL + local loopback HTTP fixture checks for both `gitmoji` and `thesaurus`.
- `tests/check_protocol.py` against production `--bins` passed pin/identity and protocol smoke checks.
- Production binaries passed fresh-profile `0.3.0-beta.24` local ZIP import via `rust-ports-wave1/parent-validation/verify-port-binaries.py` with retained archives in `packages/`.

Both revised Windows packages passed Rust tests, real-executable fixtures, and the released beta.24 importer. The Gitmoji fixture checks the launcher search flag, rejects a remote URL as an emoji icon, and verifies eight distinct secondary shortcuts. Thesaurus hides the launcher before reading the previous application’s selection and opens a fresh lookup with the captured text. The fixture tests that sequence. The Windows machine’s TLS connection to Merriam-Webster timed out during the live check. Desktop focus and revised Apple Silicon packages still need verification. [Store pins](source-pins.json) · [Windows import receipt](beta24-windows-import.json) · [Earlier Apple Silicon import receipt](beta24-macos-import.json) · [Executable fixture](tests/check_protocol.py)

## Upstream & Data Licenses

- **Gitmoji Search**: Ported from [raycast/extensions `extensions/gitmoji/`](https://github.com/raycast/extensions/tree/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/gitmoji/) (MIT, [RAYCAST-LICENSE](gitmoji/licenses/RAYCAST-LICENSE)). Bundled fallback catalog comes from `gitmojis@3.15.0` by Carlos Cuesta (MIT, [gitmojis-LICENSE](gitmoji/licenses/gitmojis-LICENSE), [NOTICE](gitmoji/NOTICE)).
- **Thesaurus**: Ported from [raycast/extensions `extensions/thesaurus/`](https://github.com/raycast/extensions/tree/c4e0f79975a011e16032382f2d1263f712f8b43c/extensions/thesaurus/) (MIT, [RAYCAST-LICENSE](thesaurus/licenses/RAYCAST-LICENSE), [NOTICE](thesaurus/NOTICE)).
