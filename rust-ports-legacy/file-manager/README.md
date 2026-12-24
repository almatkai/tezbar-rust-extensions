# File Manager for Tezbar beta.24

Native Rust process extension (`com.tezbar.native.file-manager`, protocol 1, schema version 3) remediating queue row 145 from the pinned Raycast Store source [source-pin.json](source-pin.json).

## Pinned Command

| Command | Mode | Launcher ID | Status |
| --- | --- | --- | --- |
| `manage-files` (Manage Files) | `view` | `extcmd:raycast.file-manager:manage-files` | Implemented (with identity-bound fail-closed remediation) |

## Security & Identity-Binding Remediation

- **Listing-time identity binding**: Every directory and entry action route (`browse`, `open`, `reveal`, `copy`, `copy-original`, `quicklink`, `pick-app`, `preview`, `wallpaper`, `rename`, `trash`, `delete`, `create-file`, `create-directory`, `open-current`) records the canonical parent directory identity and entry identity (`dev`, `ino`, `mode_kind`, `birthtime` on macOS; volume serial, file index, creation time, attributes on Windows) at listing time.
- **No-follow & directory-handle scoping**: Operations re-open the canonical directory with `O_DIRECTORY | O_NOFOLLOW` on Unix (`FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT` on Windows), verify `fstat` / `fstatat(..., AT_SYMLINK_NOFOLLOW)` against the recorded identity, and verify symlink targets when following symlinks (`browse`, `open`, `pick-app`, `open-with`, `copy-original`, `quicklink`, `preview`, `wallpaper`).
- **Multi-step binding**: `Rename` stores the bound `EntryRoute` in form state and re-verifies on submit; `Open With` stores the bound `EntryRoute` in picker state and re-verifies before `host.shell.openWithApp`; `Move to Trash`, `Permanently Delete`, and `Set as Wallpaper` verify before confirmation and re-verify after confirmation.
- **Scoped atomic mutations**:
  - `create-file` / `create-directory`: `openat(..., O_CREAT | O_EXCL | O_NOFOLLOW)` / `mkdirat` inside the verified directory descriptor.
  - `rename`: `renameatx_np(..., RENAME_EXCL)` on macOS (`renameat2(..., RENAME_NOREPLACE)` on Linux, `MoveFileExW(..., 0)` on Windows) with post-rename identity verification. The Unix worker reports an identity mismatch and leaves the replacement in place if another writer substitutes the destination.
  - `trash` / single-leaf `delete`: isolates the verified entry in a private `0700` directory via exclusive rename and rechecks its full identity immediately before removal. macOS Trash requires a path resolved by `F_GETPATH` and verifies that the path still names the staging directory and selected item. If removal fails, rollback preserves any item occupying the original name. The error includes a verified recovery path when possible, or reports that recovery is unresolved and gives the last known staging path.

## Unsupported or Divergent Actions

1. **Permanent recursive deletion of directories (`Delete Directory`)**: Upstream used `fs.rmSync(folderPath, { recursive: true, force: true })`. Because recursive directory tree deletion cannot assure atomic per-entry identity binding across descendants, `Permanently Delete` is intentionally omitted for directories (and explicitly refused if invoked); use **Move to Trash** for directories. When `showDeleteActions` is enabled, `Permanently Delete` remains available for single files and symlinks via private staged `unlinkat(..., 0)`.
2. **macOS-only actions (`Quick Look`, `Set as Wallpaper`, `iCloud Drive`)**: Matching upstream, these require macOS and return an explicit error on non-macOS hosts.
3. **Directory Quicklink format**: Uses `file:///` directory URLs via `host.quicklinks.create` rather than `raycast://` deeplinks.
4. **Row file icons / inline Quick Look preview prop**: GPUI protocol 1 renders text list items; `Quick Look` is exposed as an explicit action on macOS.

The [latest Apple Silicon import receipt](parent-acceptance/beta24-macos-import.json) and [Rust test log](parent-acceptance/cargo.log) cover the rename replacement check. Live Finder Trash and Windows behavior remain unverified.
