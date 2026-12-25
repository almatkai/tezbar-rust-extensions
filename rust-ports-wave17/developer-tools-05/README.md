# developer-tools-05

Seven Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-05`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `tmux-cheatsheet` | `tmux-cheatsheet` | None | Reads the prefix and changed keys from the tmux configuration, including files it sources. tmux itself is never started. |
| `winget` | `search`, `installed`, `upgradable`, `upgrade-all`, `export`, `import` | App Installer from Microsoft | Windows only. The package index is kept in a file. One change at a time; it goes on when the command is closed. |
| `youtrack` | `browse`, `create` | Server address and permanent token | Details, last comment, spent time, commands, delete (asks first). |
| `node-version-manager` | `list`, `list-remote`, `install`, `default` | nvm, nvm for Windows, fnm or Homebrew, chosen in the settings | After each change the manager's own list is read again to check it. |
| `laravel-valet` | `index` | Laravel Valet | macOS only, because Valet is. Reads Valet's own folder; `valet` makes the changes. |
| `create-link` | `copy-clipboard-for-slack`, `copy-plain-text`, `copy-html`, `copy-markdown`, `copy-custom`, `show-tabs` | A default copy format for `show-tabs`; on macOS, permission to control the browser | Titles of GitHub pull requests, issues and discussions come from `gh` when it is installed and signed in. |
| `recent-excel` | `search-recent-excel-sheets` | Folders in the settings | The folder typed with the command replaces the ones in the settings. |

## Dropped

- **`owledge-raycast`**: the service is gone. On 2026-12-25 `main.api.owledge.app` and
  `search.owledge.app` did not resolve, and `owledge.app` showed an unrelated site.
- **`raycast-port`**: it only hands Raycast's own AI, browser and window functions to other
  programs through `raycast://` links. Tezbar has no such links.

## How it was tested

The protocol tests use temporary folders, a local server in place of YouTrack and the web, and fake
`winget`, `nvm`, `fnm`, `brew`, `valet`, `gh` and `osascript` programs. The test build finds
programs only on the test's `PATH`.

## Gaps

- **Never tried for real:** any change through WinGet, nvm, fnm, Homebrew or Valet, a YouTrack
  server, and reading tabs from a real browser. The test build replaces the administrator prompt
  of WinGet and the reading of browser windows on Windows; that code is only compiled and linted.
- **`create-link` on Windows** sees the page that each browser window shows, not its other tabs,
  because Windows has no interface for them. On macOS it asks Safari and Chromium browsers for all
  tabs; Firefox has no such interface.
- **`youtrack`** shows what a command would do after "Check Command", not while typing.
- **`winget`** leaves out packages whose ID WinGet itself shortens in its table, and installed
  programs that WinGet cannot match to a source. Updates that must be named one by one are
  recognized only when WinGet speaks English. Otherwise "Update All" tries them as well.
- **`winget` as administrator** cannot be cancelled, and WinGet's messages are not shown.
- **`winget` export** takes a typed folder, because the app's file picker chooses only files.
- **`tmux-cheatsheet`** does not see keys that plugins or conditions in the configuration set.
- **`node-version-manager`** has no Homebrew on Windows and says so.
- **`laravel-valet`** cannot ask for a password. If Valet needs one, it says to run `valet trust`.
- The AI tools of the originals are not part of these ports.
