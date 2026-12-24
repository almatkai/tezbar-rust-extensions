# Date and text extensions for Tezbar beta.24

| Extension | Apple Silicon fixture coverage | Remaining differences |
| --- | --- | --- |
| Year in Progress | Progress views, custom ranges, clipboard, and tray lifecycle | The no-view commands report progress through a message. Beta.24 has no API to update launcher subtitles. |
| Link Cleaner | All eight pinned URL rules and both clipboard workflows | The success message omits the optional Paste action from upstream. The pinned Store build is for macOS. |
| Kaomoji Search | Search, copy, paste, favorites across restart, and list and grid modes | The embedded `asciilib` 1.0.1 catalog matches upstream, including its handling of duplicate JSON keys. |
| TLDR Pages | Official archive loading, language and platform filters, detail and copy, redirect validation, and retention of the last good catalog after failure | The detail view can offer all available platform variants for a command after a content search. |

Each accepted port was built in the local Apple Silicon toolchain with `cargo build --locked -j1`. The Rust tests and fixture-enabled binaries also ran with `--features fixture-network`, using disposable data and simulated host effects. The production ZIPs passed the released beta.24 importer. Year in Progress, Kaomoji Search, and TLDR Pages also passed compiled fixture and import checks on Windows x64. Interactive desktop behavior remains unverified. [Store pins](source-pins.json) · [Apple Silicon import receipt](beta24-macos-import.json) · [Windows import receipt](beta24-windows-import.json)

Run these three fixtures with `python -B tests/check_protocol.py --bins <binary-directory> --port year-in-progress --port link-cleaner --port kaomoji-search`.

Kaomoji Search uses `asciilib` data by Ian Sinnott under MIT. The data is unchanged from version 1.0.1 and its SHA-256 is `775fccc5aa14f6dfffbd68b6380c3354c4a3be216f8f4dc2307ccc9190e1436c`. The package includes the original data notice. [Data license](kaomoji-search/licenses/asciilib-LICENSE)

TLDR Pages loads one bounded archive per language from the official release. The executable fixture checks the redirect chain, safe ZIP paths, and recovery from bad archives. The default Apple Silicon binary also loaded the public archive and returned `tar` first for an exact search. The package includes attribution for the downloaded pages. [Client specification](https://github.com/tldr-pages/tldr/blob/main/CLIENT-SPECIFICATION.md#caching) · [Catalog attribution](tldr/NOTICE)
