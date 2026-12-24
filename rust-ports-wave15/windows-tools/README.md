# windows-tools

Ten Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave15/tools/verify.py windows-tools`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `putty-sessions` | `search-sessions` | PuTTY | Windows only. Typing an address offers a new SSH connection. |
| `heidisql-sessions` | `search-sessions` | HeidiSQL | Sessions come from the registry, from `portable_settings.txt` next to HeidiSQL, or on a Mac from `~/.config/heidisql/settings.json`. |
| `winscp` | `scp` | WinSCP | Windows only. Reads `WinSCP.ini` next to WinSCP, then the one in the user's folder, then the registry. The parts of a workspace are one row. |
| `windows-to-linux-path` | `windows-linux-path`, `windows-linux-path-mnt` | None | Refuses anything that is not a full path with a drive. |
| `unify-path-separator` | `unify-path-separators-in-clipboard` | None | Changes only the slashes of the text in the clipboard. |
| `remote-desktop` | `recent-connections` | None | Windows only. The computer used last comes first. Windows asks for the password. |
| `shell-apps` | `shell-apps`, `create-app` | None; PowerShell 7 and Windows Terminal are optional | Windows only. Deleting asks first. |
| `next-lens` | `list-api-routes`, `list-page-routes` | `npx next-lens@latest raycast` running in the project, an IDE in the settings | Talks only to `localhost`. |
| `winutils` | `winutils` | None | Windows only. Asks first, then runs the current script from `christitus.com/win` as administrator. |
| `bcuninstaller` | `list-applications` | BC Uninstaller, its folder in the settings | Windows only. See below. |

## Safety

- The registry is only read, and only by the names of the values that are shown. Passwords stored by
  PuTTY, HeidiSQL and WinSCP are never kept or shown.
- Programs are started below Explorer, so they stay open when Tezbar ends the extension.
- For administrator rights the extension starts itself a second time for one order, and Windows asks.
- `bcuninstaller` lists applications without administrator rights. "Refresh as Administrator" is there
  when that is not enough.
- An application is put in the queue only when a filter exists that fits it and no other entry of the
  exported list. Entries that nothing tells apart cannot be queued.
- Before an uninstall, one question names the applications and the programs that still run from their
  folders. Only those programs are closed; Windows, `Program Files` and the user's folders themselves
  never count as the folder of an application. If one cannot be closed, nothing is uninstalled.
- BC Uninstaller reports success even when an uninstaller failed. So the list is read again, and what
  is still installed is named.

## How it was tested

The protocol tests use a temporary home folder, a file in place of the registry, and small fake
programs in place of PuTTY, HeidiSQL, WinSCP, `mstsc`, PowerShell, `cmd`, Windows Terminal and
`BCU-console`. The test build takes a folder in that home for the system drive, sees only processes
that run from there, and never asks for administrator rights.

## Gaps

- **Never tried for real:** the programs above, the administrator prompt, WinUtil and an uninstall.
  The options for `BCU-console` and its list format follow the source of versions 5.0 and 5.8.1.
- **macOS:** four extensions are for both systems (`heidisql-sessions`, `windows-to-linux-path`,
  `unify-path-separator`, `next-lens`). On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- **`shell-apps`** cannot create quicklinks, because Tezbar has no links that open a command. An app
  still starts by its name through the argument of `shell-apps`.
- **`shell-apps`** takes a command as a single line of up to 7,000 characters.
- **`bcuninstaller`** cannot stop a running uninstall; closing BC Uninstaller's own window does.
