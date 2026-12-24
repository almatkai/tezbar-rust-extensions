# project-openers

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Quick Open Project | `index` | "Paths to index", for example `~/work,~/projects` | Wildcards `*`, `?`, `[a]`, `{a,b}` and `**` (six levels). Often used projects come first. Stops at 5,000 projects, 20,000 files or 10 seconds and says so. |
| Repository Manager | `list` | Projects folder; Git for status, history and pull | Scans up to 10 levels, 2,000 repositories, 50,000 folders or 15 seconds. Pull, sending an AI brief and deleting a settings file ask first. Scripts stop when their page is closed. `tokei` is optional. |
| Fork Repositories | `fork-repositories`, `menu-bar` | The Fork Git client | Reads Fork's `repositories.toml` or `.json`, never writes. The menu returns after a restart and follows changes of Fork's list. |
| Windows Terminal | `open-profile`, `open-with-terminal` | Windows Terminal, or the folder of a portable copy | Windows only. Reads `settings.json` with comments and trailing commas; hidden profiles are left out. |
| Conventional Comments | `comment`, `commit` | None | Pastes into the app behind the launcher. Remembers the commit format. |

## How things are started

Tezbar ends every process an extension started when the extension goes idle. A terminal would be
closed with it. `src/launch.rs` therefore asks Explorer to start terminals; editors and browsers
go through `host.shell.openWithApp`. Folder scans never follow links or junctions, with one
exception: a link directly inside a "Paths to index" folder is listed as a project.

## Gaps

- `resizeEditorWindowAfterLaunch` and `windowResizeMode` have no effect: they need Raycast's window
  management.
- The Raycast AI tools are not ported. The repository brief names new files without sending their
  content.
- Repository Manager shows the last 50 commits of a branch, and lists show 100 rows; typing narrows
  them.
- just recipes that need a parameter are not listed, because there is nowhere to enter it.
- A New Tab menu pattern that uses look-around cannot be evaluated; profiles then keep their usual
  order and a notice says why.
- An existing terminal chosen as a shortcut (`.lnk`), other than Windows Terminal, PowerShell and
  Command Prompt, gets the folder as its argument; not every terminal understands that.

## Tested

On Windows 10 with temporary folders, real Git repositories made by the tests, and fake terminals
and package managers. Not tested: the real Fork and Windows Terminal programs, "Open as
Administrator" beyond its arguments (it raises a Windows prompt), the
menu redrawing by itself when Fork's list changes, a real AI service, and macOS,
where the code is written but has never been compiled or run.
