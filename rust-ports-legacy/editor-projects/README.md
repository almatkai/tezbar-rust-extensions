# Editor project ports for Tezbar beta.24

This standalone Rust workspace contains four process binaries. The native manifests sit in the directories with the same names. [source-pins.json](source-pins.json) records the queued Store UUIDs, source commits, source manifest digests, and exact command IDs. Each directory also contains the corresponding upstream manifest. The original package icons are covered by the [Raycast license](RAYCAST-LICENSE).

| Package and binary | Tezbar commands | Project source |
| --- | --- | --- |
| `vscode-project-manager` | `search-project-manager-projects` | Project Manager's `projects.json` and three discovery caches under the selected Code variant or Projects Location. |
| `cursor-recent-projects` | `index`, `open-with-cursor`, `open-new-window`, `extensions`, `install-extension`, `active-workspaces` | The single `history.recentlyOpenedPathsList` value in Cursor's `state.vscdb`, plus the installed extension index for its separate management command. |
| `zed-recent-projects` | `open`, `search`, `open-new-window` | Zed's channel-specific workspace database, schema 34+, ordered by recency. |
| `jetbrains` | `recent`, `recentMenu` | Toolbox 2/3 channel metadata, its project preferences, and IDE `recentProjects.xml` or `recentSolutions.xml`. |

## Desktop behavior

Ordinary opens, file-manager selection, reveal, clipboard, and tray actions use Tezbar's typed host methods. VS Code remote folders use the registered editor URI scheme. Cursor's extension management and window options, Zed's window options and multi-root or remote workspaces, and JetBrains macOS shell-script opens use each editor's own launcher with arguments passed individually. Cursor Marketplace search uses the public Visual Studio Marketplace endpoint used by the pinned extension. Cursor itself decides which extensions it can install.

Project metadata queries are local and read-only. Pins, hidden items, and recent ranking changes made in Tezbar use the package's own storage. Git branches come from `.git/HEAD`. Tests use disposable metadata and a mock host for desktop effects.

## Parity gaps

- **VS Code Project Manager.** Beta.24 supports reveal and opening with the configured editor, terminal, or Git client. The upstream general Open With picker and Trash action have no matching typed host method. Project ranking uses Tezbar's recent visits.
- **Cursor.** The active-workspaces command offers to open Cursor so users can inspect its windows. Beta.24 provides no typed API to enumerate, focus, or close Cursor windows. The Close Other Cursor Windows preference uses the CLI's reuse-window option for local projects and the registered URI's window behavior for remote projects. Project removal is a Tezbar hide operation. Windows uses Cursor's Windows metadata location and installed Electron CLI files where available. The pinned upstream Store manifest lists macOS.
- **Zed.** Show Open Status is retained as a preference. Identifying and closing an individual live Zed window needs an editor or host window API. Cursor and Zed both keep removals local to Tezbar. WSL uses Zed's Windows launcher and SSH uses the editor CLI. Container connection types are skipped. Old schemas require migration by Zed.
- **JetBrains.** The tray includes Favorites, Recent, Toolbox, and a shortcut into the full searchable view. The full view contains IDE filters. The upstream tray's per-IDE submenus, Toolbox settings writes for sort order, and editor history edits are outside this port. Existing Toolbox favorites and hidden records are read. Tezbar stores its own changes. On Windows, project launches use the installed IDE executable or the optional protocol fallback. Toolbox-generated `.cmd` wrappers require a command interpreter and the port uses the IDE executable path for that platform.

Editor reference links for runtime formats and launch flags are in the [VS Code CLI docs](https://code.visualstudio.com/docs/configure/command-line), [Zed workspace database docs](https://zed.dev/docs/troubleshooting), [Zed CLI docs](https://zed.dev/docs/reference/cli), and [JetBrains Toolbox Projects docs](https://www.jetbrains.com/help/toolbox-app/manage-local-projects-and-ides.html).

## Verification

From the repository root, with the four binaries built into the same target directory:

```powershell
cargo +stable fmt --check --manifest-path rust-ports-wave5/editor-projects/Cargo.toml
cargo test --locked --offline -j1 --manifest-path rust-ports-wave5/editor-projects/Cargo.toml --target-dir target/editor-projects
cargo build --locked --offline -j1 --manifest-path rust-ports-wave5/editor-projects/Cargo.toml --target-dir target/editor-projects --bins
python rust-ports-wave5/editor-projects/test_protocol.py target/editor-projects/debug
```

The transport tests stand in for the host app and do not require a desktop login, real installations, or real editor history. Package import and a live beta.24 desktop check are separate from these tests.
