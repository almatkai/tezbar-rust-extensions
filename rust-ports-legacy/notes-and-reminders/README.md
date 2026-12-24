# Quick Notes for Tezbar beta.24

Independent Quick Notes Rust port under `rust-ports-wave8/notes-and-reminders` (upstream `biknandy/quick-notes`, MIT, commit `480c8790efdca370fda96f8f95bc914604e362d5`, Store ID `c678e5e0-0b84-4985-af11-a72871163b50`).

## Scope & Preserved Workflows

All seven pinned ordinary commands are preserved (`index`, `create`, `manage-tags`, `search`, `export`, `import-notes`, `sync`), covering note creation, drafts (`Save as Draft` / publish via `Save Note`), editing, copy, external open, info panel metadata, sorting, tag management, live search, non-overwriting export, bounded Markdown import, and manual folder sync.

## File Handling & Safety Guarantees

- **Non-overwriting exports**. Quick Notes allocates deterministic unique filenames and installs them with an exclusive link on macOS. Each export submit action can write once, even if the host discards the action's session state. A failed write returns a fresh submit action with the selected folder filled in.
- **Single-use note forms**. Save Note and Save as Draft share one worker-owned token. Validation errors let the same form submit again. Once the worker claims the token, replaying either action cannot save again even if Tezbar cancels the response after the write. A rolled-back save returns a fresh form with the submitted values.
- **Managed updates and disposal on macOS**. Across operations, a managed file is identified by its stored path and SHA-256. A byte-identical replacement already at that path when preflight reads it is treated as managed. During capture, Quick Notes opens the live entry without following symlinks, matches the device and inode observed at preflight, and holds the open file across the move into private staging. It then checks the captured entry's device, inode, and SHA-256. It installs replacements and restores captured files without overwriting an occupied path. Disposal only unlinks the verified private entry.
- **Filesystem and store rollback**. Quick Notes retains the original file until all Markdown writes and the atomic replacement of `storage.json` succeed. On failure it rolls back in reverse order, checking the identity and hash of its own output before removing it. Renamed and deleted notes' previous paths are cleaned up after the new store is visible, while the store lock is held.
- **Recovery**. If another file occupies a name during rollback, Quick Notes preserves both files. The error or extension log identifies the preserved file under `.qn-stage-*` in the chosen folder. A process or power interruption can also leave a staging directory. Inspect these directories and compare their Markdown with the current notes before moving files back to free names. Quick Notes keeps existing staging directories out of folder sync.
- **Bounded list views**. Markdown previews use at most 4 KiB per row. Tag grouping shares the 200-row and 1 MiB row-and-action budgets across all sections. Search still checks the full note, and Copy Note reads the full body from the store.
- **Metadata & formatting preservation**: `parse_markdown_note` and `serialize_note_to_markdown` preserve custom YAML frontmatter keys and leading indented Markdown (such as 4-space code blocks), and `sync` avoids rewriting already-synced managed files unless modified in-app.
- **Safe read-only import for unmanaged files**: `import-notes` and unmanaged `.md` files discovered during `sync` are read with bounded UTF-8/size (`4 MiB`) limits and never overwrite or delete the unmanaged source files on disk. Once an imported note is edited in-app and promoted to its own managed file, subsequent syncs do not overwrite it from the original unmanaged source.
- **No bulk disposal**: `Delete All Notes` and `Delete All Tags` bulk disposal actions are intentionally omitted (and rejected if invoked); single-note `Delete Note` and single-tag `Delete Tag` remain available with confirmation.
- **Consistent bounds & manual sync / drafts in beta.24**: Store capacity and manual `sync` are both bounded to `1000` notes/files (`500` files per import batch, `4 MiB` per `.md` file). Tezbar beta.24 does not schedule background `no-view` intervals (`refreshMs: null`), so `sync` runs as an explicit bounded manual sync; similarly, beta.24's form protocol delivers `formValues` only on explicit `submit-form` actions (not `dispose-session`), so drafts are saved explicitly via **Save as Draft**.

## Verification

Apple Silicon is the acceptance target for the filesystem race checks. Disposable Rust fixtures cover late batch conflicts, swapped leaves, concurrent name occupancy, a failed store persist after Markdown installation, and cancellation after each save mode persists, followed by replay of both actions from the discarded form. The production executable JSONL fixtures use temporary profiles and simulated host replies. The released Tezbar beta.24 importer checks the exact retained ZIP and the installed executable.

[Source pin](source-pins.json) ? [Protocol results](protocol-results.json) ? [Apple Silicon import receipt](beta24-macos-import.json) ? [Apple Silicon ZIP](packages/quick-notes-aarch64-apple-darwin.zip) ? [Package notice](quick-notes/NOTICE)
