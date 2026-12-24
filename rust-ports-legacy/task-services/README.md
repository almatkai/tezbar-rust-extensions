# Task services for Tezbar beta.24 on Windows

Trello (7 commands), Asana (2), and ClickUp (6) are native Rust process extensions for Windows x64. The [source pins](source-pins.json) record the Store identities, pinned Raycast revisions, upstream paths, and ordinary command modes. Each package includes the corresponding icon and MIT license.

- **Trello** searches cards and boards, shows assigned cards and board lists, and creates, moves, and deletes cards. The delete form accepts cards from its loaded list and names the selected card in the confirmation dialog. Web and clipboard actions use Trello HTTPS links. Trello desktop deep links and Raycast's default-open-target preference are outside this port.
- **Asana** supports task and subtask creation, My Tasks, completion, renaming, deletion, and changes to assignees, due dates, projects, sections, and tags. It carries the pinned start-date and completed-task preferences. HTML notes render as plain text.
- **ClickUp** adapts the pinned macOS Raycast package to Windows. The native package keeps the Store slug `manage-clickup-tasks` and reads provenance from the upstream `extensions/clickup/` directory. Its default-list picker replaces manually entered Raycast list IDs, and the choice survives process restart. Browse workspaces, spaces, folders, lists, tasks, and nested Docs pages. Capture, task edits, status, and My Tasks use the ClickUp public API. Default team and space preferences, Raycast AI tools, and Raycast preference migration are outside this port. [ClickUp Docs API](https://developer.clickup.com/reference/getdocpagespublic)

Each provider uses user-supplied credentials validated before saving. Credentials and ClickUp's default list use Windows DPAPI in the extension data directory. A callback is tied to the session, rendered revision, and saved account. The adapter consumes mutation callbacks before dispatch and keeps the replay fence through SDK cancellation. When a confirmed change is followed by a failed refresh, the view acknowledges the change and offers a refresh. Providers may leave transport failures ambiguous. Check the provider before initiating a fresh submission in that case.

The port uses bounded result sets and fixed provider HTTPS origins. Provider pagination and migration of Raycast data are outside this batch. Verification uses synthetic credentials and loopback fixtures. Live account access, visual desktop interaction, and macOS runtime are unverified.

## Reproduce Windows verification

Run from this directory on Windows x64 with a warmed Cargo cache and the released Tezbar `0.3.0-beta.24` executable at the path below. The first build enables the loopback-only fixture transport. The second build uses Cargo's default features and supplies the binaries for the import verifier. The verifier creates disposable profiles and retains the ZIPs after checking the installed binary and command metadata.

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path ../../rust-ports-wave4/search-reference/target).Path
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:PYTHONUTF8 = '1'
$env:PYTHONDONTWRITEBYTECODE = '1'
$bins = Join-Path $env:CARGO_TARGET_DIR 'debug'

cargo test --locked --offline -j1 --features fixture-network
cargo build --locked --offline -j1 --bins --features fixture-network
python tests/test_protocol.py $bins fixture

cargo build --locked --offline -j1 --bins
python tests/test_protocol.py $bins production
$hostExe = Join-Path $env:TEMP 'tezbar-beta24-port-import/tezbar.exe'
$ports = @()
foreach ($slug in @('trello', 'asana', 'manage-clickup-tasks')) {
    $ports += @('--port', $slug, (Join-Path $bins "$slug.exe"))
}
python ../../rust-ports-wave1/parent-validation/verify-port-binaries.py $hostExe beta24-windows-imports.json --archive-dir packages @ports
```

The [protocol log](beta24-windows-protocol.txt) records the Rust tests, synthetic provider sessions, and production checks. The [beta.24 import receipt](beta24-windows-imports.json) records installed executable and archive digests for all three packages. The [ZIP checksums](packages/SHA256SUMS) cover the retained packages.

From the repository root, `pnpm typecheck` passed. The first `pnpm test` run reported 112 failures. A retry with `pnpm test --maxWorkers=2 --reporter=dot` passed all 750 enabled tests, with 3 skipped.
