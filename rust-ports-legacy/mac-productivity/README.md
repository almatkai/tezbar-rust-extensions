# Wave 6 macOS productivity ports

These four schema 3 Rust processes preserve the queue-pinned Store IDs, slugs, command IDs and command modes. The exact upstream manifests and their hashes are in `upstream/` and `source-pins.json`. Upstream and native manifests all declare macOS. Validation targets arm64 using the released Tezbar 0.3.0-beta.24 importer.

| Port | Implemented | Known gaps |
| --- | --- | --- |
| Easy New File | Quick creation, Finder destination with a configurable fallback, selected-text or clipboard fallback, built-in templates, named copies of user templates and open or reveal after creation. File creation uses atomic, non-overwriting writes. Word, PowerPoint and Excel use blank OOXML files generated with python-docx 1.2.0, python-pptx 1.0.2 and openpyxl 3.1.5. | Template previews, in-place removal and grid inset controls are absent. Custom templates are capped at 32 MiB. The empty-argument quick command returns the template view directly. Finder Automation permission and its desktop behavior still need live UI verification. |
| Open Folders | Lists user folders and downloads, opens the most recent download, supports file and folder speed dials, browses subfolders, persists pins and recents, opens the standard locations and supports Finder window or tab preferences. The download Trash action requires confirmation. | Quick Look is absent. Native Finder tab control and the confirmed Trash action remain unverified. The protocol test cancels the Trash dialog. |
| Bear Notes | Read-only Bear 1 and 2 SQLite search, exact tag filters, plain-text preview and copy, native note links, note creation and web capture, and a recent-notes tray. Search excludes archived and trashed notes and masks encrypted bodies. | Case folding follows macOS SQLite and is ASCII-only. Rich previews, attachments, backlinks, inline tag picker, editing and Raycast AI tools are absent. The native tray protocol is tested without desktop click-through. |
| Craft | Discovers synced regular and Setapp containers, searches the local FTS5 index, opens blocks and previews documents, creates documents through Craft links, opens Daily Notes and sends append links with a copy-and-open fallback. Space names, enablement and selection persist in Tezbar storage. | Date parsing covers ISO dates, today, yesterday, tomorrow, and last or next weekday. Full natural-language date parsing, migration of Raycast settings and Raycast AI or Craft API tools are absent. Craft's optional API connection is only required by the upstream API tool, outside the four launcher commands. Compatibility with a live Craft index remains unverified. |

## Verification

Run from this directory on Apple Silicon with the Rust 1.98.1 toolchain on PATH.

```sh
cargo build --locked --offline -j1
python3 -B tests/check_protocol.py target/debug > protocol-results.json
python3 -B tests/verify_import.py /tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar target/debug protocol-results.json
```

The tests substitute disposable homes, databases, files and Tezbar profiles. They capture app URLs and Finder effects through a mock host. The real importer is independently verified against the released executable hash and checks installed binary digests and command metadata. No private note data, real app mutations or sharing operations are exercised.
