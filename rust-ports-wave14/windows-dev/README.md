# windows-dev

Ten Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave14/tools/verify.py windows-dev`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `adb` | 20 commands: screenshot, current activity, Wi-Fi, airplane and dark mode, layout bounds, font and display size, animation scale, language and developer settings, open link, type text, uninstall, clear data, force stop, soft kill, restart adb | Android SDK Platform-Tools, SDK folder in the settings, a device with USB debugging | Commands that touch an app check that it is installed, ask first, and remember its id. Screenshots go to `Pictures/adb-screenshots` and the clipboard. |
| `scoop` | `installed`, `search`, `outdated`, `list-buckets`, `add-bucket` | Scoop; `scoop-search` is used when present | Windows only. One change at a time; it goes on when the command is closed, and its result is checked against Scoop's own lists. |
| `wsl-manager` | `list-distros`, `open-project` | WSL; VS Code, Cursor or another editor for projects | Windows only. Terminate and uninstall ask first. |
| `windows-environment-variables` | `list-envvars`, `edit-path`, `add-envvar` | None; system variables ask for administrator rights | Windows only. Values that look secret are hidden. Variables Windows needs cannot be deleted. The last user PATH changes can be undone. |
| `windows-domain` | `my-user`, `search-user` | A computer joined to a domain | Windows only. Asks the domain through Windows PowerShell; search text is escaped. |
| `kill-node-modules` | `kill-node-modules` | None | Asks before deleting. Refuses links, junctions, anything not named `node_modules` and anything outside the chosen folder, and checks again right before deleting. |
| `port-from-project-name` | `generate-port`, `view-port-history` | None | Same ports as the original; a port already taken by another project moves to the next free one. |
| `git-co-authors` | `choose-coauthor`, `add-or-edit-author`, `clear-authors`, `load-co-authors` | Git, only to load authors from repositories | Repositories are only read. |
| `git-batch-tools` | `batch-pull`, `batch-status` | Git, project folders in the settings | Pulls are fast-forward only; repositories with uncommitted changes are left alone. |
| `chmod-lookup` | `chmod` | None | Converts numbers and letters both ways. |

## How it was tested

The protocol tests use temporary folders, repositories made for the test, and fake `adb`, `scoop`,
`scoop-search`, `wsl`, `powershell`, `rundll32`, `cmd` and editor programs. The test build finds
programs only on the test's `PATH` and keeps environment variables in a file.

## Gaps

- **Never tried for real:** an Android device, changes through Scoop, WSL, a domain controller, and
  writing the registry, including the administrator prompt. The registry code is compiled and
  linted, but the tests replace it.
- **macOS:** the six extensions for both systems were built and tested only on Windows.
- **Folders are typed.** The forms of `kill-node-modules` and `git-co-authors` take a path (`~`
  works) because the app's file picker chooses only files.
- **`adb-write`** types plain Latin text only; Android's `input text` cannot do more.
- **`wsl-manager`** does not offer Notepad for projects, because it cannot open a folder. Nano and
  Micro open empty in the project folder.
- **`chmod-lookup`** reads five or six digits as a full file mode (`40755` is a folder).
- **`git-co-authors`** orders authors by how often they are copied or pasted here, not by use in
  other programs.
