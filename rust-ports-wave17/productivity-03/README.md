# productivity-03

Ten Raycast extensions as native Rust executables. `src/shared.rs` holds the screens, rows, forms and file
helpers, `places.rs` the folders of the user, `html.rs` reads web pages, `secrets.rs` encrypts for the current
user, `launch.rs` and `detached.rs` start Chrome, `window_walker/system.rs` works with real windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| link-bundles | `search-link-bundles`, `create-link-bundle` | Google Chrome, or none with the default browser | Up to 50 links per bundle; Chrome is found by itself on Windows. |
| logitech-litra | `manage-devices`, `manage-temperature-presets`, `manage-brightness-presets` | [litra](https://github.com/timrogers/litra-rs) 2.4 or 3.x (not 3.0.0 or 3.1.0) | The back light of a Beam LX needs litra 3. |
| md-to-excel | `md-to-excel` | none | Copies tab-separated cells. |
| memo | `index`, `save_to_last` | own Notion connection token | The token is checked, then kept encrypted. |
| obs-clippings | `index` | folder in the vault, AI prompt | Never replaces a note. Without an AI answer the clipping is still saved. |
| obsidian-link-opener | `index`, `select-vault`, `refresh-index` | an Obsidian vault | Reads only the start of notes that changed. Never writes to the vault. |
| paperless-ngx | `index`, `documentForm` | server address, API token | `http://` works for a home network. A redirect is refused, so the token stays with the server. |
| synonyms | `find-synonyms` | Tezbar AI, or a key for one of the other services | |
| time | `index` | none | |
| window-walker | `list-windows` | none, **Windows only** | The original uses Windows calls too. Closing asks first. |

Nothing was dropped, and no extension is for macOS only.

## Gaps

- **memo**: the original signs in through its author's Notion registration. The port asks for a token of a
  connection that the user creates, and shows the steps. It lists the first 25 pages for a search.
- **synonyms**: a word is looked up with Enter, not on every pause in typing, so half-typed words cost nothing.
  The answer appears in one piece. The default models for Groq, Together.ai, Fireworks.ai and Anthropic are current ones (checked on 2026-12-25), because models of the original are retired.
  OpenAI starts with `gpt-6-luna`, and a saved model that OpenAI switched off or ends on 14 January 2027 is replaced by
  its successor. Words are read aloud with `tts-1` until OpenAI ends it on 6 January 2027, then with the chat model
  `gpt-audio-1.5`, because OpenAI offers no other plain speech model. That one costs more and may not say every word exactly;
  the setting "OpenAI API Key" says so.
- **obsidian-link-opener**: only `http` and `https` addresses are listed, not `mailto:` or `obsidian:`. Of the
  patterns under "Excluded files", plain names and paths work, other regular expressions do not. The first 100
  matches are shown.
- **paperless-ngx**: the first 50 matches are shown, the first 16 of them with a preview. Files of up to 200 MB
  can be uploaded.
- **obs-clippings**: only the paragraphs of a page are saved, without pictures and lists. Pages of more than 4096
  characters get no summary.
- **window-walker**: windows of programs that run as administrator may refuse to be moved, minimized or closed.
  Windows on other virtual desktops are not listed. Store apps show a general icon.
- **Not tried for real**: Notion, Paperless-ngx, the AI services and a Litra lamp. They were replaced by local
  answers and a stand-in program in the shapes of their documentation. Chrome was not started, and no real window
  was switched, moved or closed: the unit tests only list windows, screens and one icon. The macOS keychain was
  replaced by a file in the tests.

## Checks

`python rust-ports-wave17/tools/remote.py productivity-03` printed `productivity-03 PASSED` on 2026-12-25:
40 unit tests and 18 protocol tests on Windows, 32 and 15 on macOS. The difference is code for Windows only.
