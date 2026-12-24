# docs-b

Ten documentation and reference extensions in Rust. Nothing here needs an account.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Code Wiki | Open Page, Search Repos | None | Without an argument, Open Page uses the page in the browser window behind Tezbar. |
| Zread.ai | Open Page, Open Trending Page | None | Takes a GitHub address, a clone address, `owner/name` or the browser page. |
| Craft CMS | Search Documentation, Search Plugins | Docs versions and view mode | Results, glossary and plugin list are kept for a day and stay readable offline. Bookmarks and the last section are remembered. |
| CoCart Docs | Search, API Reference, Hooks & Filters, Error Codes, Recent, Quick Links, What's New, Menu Bar | None | Reads the one-file edition of the docs and its OpenAPI files, kept for an hour. |
| Pianoman | Search Piano Chord | None | Chords, notes, inversions and keyboards are calculated; no network. |
| NodebookMD | Search Houdini Docs | The NodebookMD app | Talks to the app's server on ports 48800 to 48809 of this computer and starts the app when it is installed but closed. |
| Reka UI | Search Components | GitHub token optional | The token goes to `api.github.com` only and is not stored by the extension. |
| FRC Programming | Java docs, C++ docs, Status Lights, Unit Converter | None | Class indexes are kept for a week. |
| Aqua Registry Search | Search Aqua Registry | None | The registry file is kept for a day. |
| Pele | Create Diagram | Save folder optional | Diagrams are drawn on this computer with `mermaid-rs-renderer` and `resvg`. Images and links inside a diagram are never opened. |

`src/lib.rs` includes two files of wave 13 by path: the active browser tab (`web-links`) and the
start of a program that outlives the command (`file-tools`).

## Gaps

- **Code Wiki, Zread.ai:** reading the browser page is tested with a supplied address, not with a real browser.
- **NodebookMD:** a page enters the history when it is opened or copied. Staying on a row for three
  seconds does not add it, because Tezbar does not report the selected row. The tests use a fake
  server; starting the real app was not tried.
- **FRC Programming:** the C++ index lists classes without members. The converter remembers the text
  but not the selected row. The status light page of docs.wpilib.org redirects to its new address.
- **Pele:** "Match the System" follows Windows or macOS, not a theme chosen in Tezbar, because
  extensions are not told about it. The layout is not that of the original Mermaid library, and
  labels at line ends can sit close to the line. An `init` block may set colors and flowchart
  spacing; its `theme` name is ignored in favor of the chosen theme. SVG text is saved as shapes.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
