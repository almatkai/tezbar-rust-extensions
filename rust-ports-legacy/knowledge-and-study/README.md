# Knowledge and study native ports

These Apple Silicon process extensions use the pinned command IDs, modes, Store UUIDs, icons, and Raycast MIT license from queue rows 292, 322, and 324. Each package keeps its source commit, original manifest hash, and icon hash in `source-pin.json`.

| Row | Extension | Ordinary commands |
| --- | --- | --- |
| 292 | Search Zotero | `commandSearchZotero` (view) |
| 322 | Obsidian Bookmarks | `save-bookmark` (view), `search-bookmarks` (view), `clear-cache` (no-view) |
| 324 | Anki | `decks`, `browseCards`, `addCard`, `viewStats` (all view) |

## Local workflows

**Search Zotero** uses the desktop Local API. Start Zotero and enable local application access in Advanced settings. Search uses My Library by default, or the configured numeric group ID. The command filters by collection, opens the item or a PDF, and copies DOI, bibliography, BibTeX, citation keys, and links. References use a Zotero-installed style. Custom CSL files, Better BibTeX export or cache integration, recent-open ordering, and the pinned SQLite search ranking are outside this port. [Zotero Local API](https://www.zotero.org/support/dev/web_api/v3/local_api)

**Obsidian Bookmarks** builds on `rust-ports-wave10/reading`. Set an absolute vault path and the bookmark folder. Saving and editing preserve the existing Markdown workflow. The port adds date, folder and tag filters, a vault inspector, read state, favorites, and a confirmed move to the vault's `.trash` directory. With macOS browser automation permission, the save form can prefill from a supported browser and capture bounded text from the matching tab for review before saving. Opening a link in the current window adds a tab when browser automation is available and otherwise delegates to the default browser. Raycast's browser add-on, page article-to-Markdown conversion, inline remote favicons, and manual favorite ordering are outside this port. Real browser focus and automation permission prompts require manual verification. [Pinned Obsidian source](https://github.com/raycast/extensions/tree/459326f4f557692a79246dba2d013746f56d724b/extensions/obsidian-bookmarks)

**Anki** uses AnkiConnect v6 on loopback. Open Anki with the add-on installed. Set the port, optional API key, and optional required profile in extension settings. Each session binds to the active profile. Add, edit, create, and delete actions use one-time confirmation and read back the affected deck or note where available. Study opens Anki's reviewer, which handles grading and media. AnkiConnect exposes profile reads and writes as separate requests. Profile checks guard against an observed switch, with a small race if Anki changes profiles between the last check and the write. In-launcher grading, collection sync, and Raycast AI tools are outside this port. [AnkiConnect source](https://github.com/FooSoft/anki-connect)

## Verification

`tests/build-macos.sh` builds serially with the locked dependencies and shared Apple Silicon target. The `fixture` binary uses an injected tab and Zotero port. The production binary uses the standard Zotero endpoint and macOS browser automation. Both Anki binaries use the configured loopback port.

Run `python3 tests/verify.py ../../rust-ports-wave1/queue.csv --variant fixture` and repeat with `--variant production`. The tests launch real JSONL subprocesses against disposable data. Zotero uses port 23119 for the production smoke, so the smoke requires that port to be available. Production Obsidian smoke covers the vault search and Clear Cache workflows. The package checker imports the production ZIPs into fresh beta.24 profiles and verifies the installed executable digest and command metadata.

Build, fixture, production, and import receipts are under `proof/`. Verified fixture and production executables are under `binaries/`. The beta.24 ZIPs and their trusted import manifests are under `packages/`.
