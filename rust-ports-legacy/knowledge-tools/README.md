# Wave 6 knowledge tools

The four schema-3 Rust processes preserve the pinned Raycast Store UUIDs, slugs, command names, and command modes. See [source-pins.json](source-pins.json) for upstream package hashes and the separate upstream and port platform lists. The source manifests target Windows x64 and Apple Silicon macOS.

| Port | Behavior | Known gaps |
| --- | --- | --- |
| Git Repos | Scans configured roots for local repositories and worktrees, shows branch and path, and optionally includes submodules. Can open or copy paths, clone into a configured root over HTTPS with Git on PATH, and move a checked stand-alone repository to Trash after confirmation. | Scan results are bounded. Cloning is HTTPS-only. The removal check uses existing local remote-tracking refs without fetching and excludes linked worktrees, submodules, and the scan root itself. Favorites, usage-based sorting, force removal, and the Raycast app picker are absent. |
| Obsidian Smart Capture | Captures manual notes, source URLs, and selected text into new Markdown files in an explicitly configured local vault. Works through the same filesystem flow on both platforms. | Upstream is macOS-only. The port requires an existing vault and destination folder. Raycast AppleScript browser context, Advanced URI, page and transcript extraction, AI summaries, and remembered submit destinations are absent. |
| Raycast Explorer | Browses the live Ray.so catalog for prompts, presets, Quick Links, themes, and snippets. Search, details, content copying, and pages are handled by the Rust process. Compatible HTTP(S) Quick Links can be added through the host's native Quick Link dialog. | Raycast-specific links, local paths, and complex dynamic templates remain browsable. Only compatible web Quick Links are eligible for native import. Snippet, prompt, preset, and theme import, batch selection, upvotes, and Raycast AI tools are absent. |
| X.com | Opens signed-in X pages for account commands and sends search, profile, and draft inputs to X in the browser. The no-view selected-text command opens a prefilled draft for review. | This is a browser-backed port. Raycast's OAuth client, in-app timelines and analytics, media and thread drafting, DM and post submission, and AI tools are absent. Bookmark folders and analytics depend on X account access. |

## Local verification

From the Tezbar root, reuse the Wave 4 target directory on Windows.

```powershell
$port = 'rust-ports-wave6/knowledge-tools'
$target = 'rust-ports-wave4/search-reference/target'
cargo build --locked --offline -j1 --target-dir $target --manifest-path "$port/Cargo.toml"
python -B "$port/tests/check_protocol.py" "$target/debug" --live-explorer
python -B "$port/tests/check_import.py" '<released beta.24 Tezbar executable>' "$target/debug"
cargo build --locked --offline -j1 --target-dir $target --manifest-path "$port/Cargo.toml" --features fixture-network --bin raycast-explorer
python -B "$port/tests/check_protocol.py" "$target/debug"
```

Use the corresponding local target path and the beta.24 app's executable on Apple Silicon. The dev profile disables debug information and incremental compilation. The default build always uses Ray.so. The fixture-only build can use a loopback HTTP source and should stay out of packages.

The protocol test uses disposable Git metadata and cancels the Trash confirmation. It writes Obsidian notes into a disposable vault, captures X URLs without opening them, and checks Explorer browsing, search, details, copy, and Quick Link requests. The importer test verifies the released host hash and imports temporary ZIPs in disposable Tezbar profiles. The Quick Link dialog replies in the protocol test are synthetic. Desktop click-through and native Quick Link persistence through the dialog remain separate verification steps.
