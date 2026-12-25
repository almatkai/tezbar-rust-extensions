# system-01

Seven Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py system-01`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `folder-cleaner` | `cleanFolder` | The folder to clean | Shows where each file goes and asks before it moves any. A file whose name is taken stays where it is. Folders and links are left alone. |
| `gemini-cli` | `sessions` | None | Reads the older `.json` and the newer `.jsonl` session files. Reads no other file of Gemini CLI except its project list. |
| `codex-manager` | `mcp-servers`, `skills`, `doctor` | None when Codex uses its usual folder | Asks before each change to `config.toml`, and keeps comments and settings it does not know. Stored keys are replaced by marks such as `‹hidden 1›`, also in copied JSON. |
| `figma-variables` | `index` | Access token and file key | Figma gives variables only to Enterprise organizations. |
| `putio` | `files`, `search-files`, `new-transfer`, `transfers`, `history` | Token from put.io/raycast | Deleting always asks, and says whether the trash of the account is on. |
| `buildkite` | `search-pipelines`, `my-builds` | API token with GraphQL access; the organization for the pipelines | Unblocking steps asks first. |
| `namecheap` | `domains` | API user, key, username and client IP | Only reads. The public IP address is entered in the settings, as in the original. |

All of them run on macOS and Windows.

## Dropped

- **`not-diamond`**: the service it needs is switched off. On 2026-12-25 `api.notdiamond.ai` answered
  "This service has been suspended by its owner" (503) for its model routes, and
  `app.notdiamond.ai`, where keys were made, answered `DEPLOYMENT_PAUSED` (503). The company's site
  now shows only a different product, a coding router with a waiting list.

## How it was tested

The unit and protocol tests use temporary folders, a pretend home folder and a local server in
place of the web services. In the test build, "trash" is a folder in the pretend home: on macOS a
fake `osascript` moves files there, and on Windows the test build does it itself.

## Gaps

- **Never tried for real:** an account at put.io, Buildkite, Figma or Namecheap, the real trash of
  either system, and files written by a real Codex or Gemini CLI. The code for the Windows Recycle
  Bin is only compiled and linted.
- **`folder-cleaner`**: the folder of a rule is typed, because the app's file picker chooses only
  files.
- **`gemini-cli`**: the copied resume command is for PowerShell on Windows and for a POSIX shell on
  macOS.
- **`codex-manager`**
  - Keys are recognized by the name of the setting or argument and by their look. All values of
    `env` and of headers are hidden. A key given as a plain argument with no telling name, and
    which looks like an ordinary word, would be shown.
  - `description` and other settings without a form field, such as `url`, are kept but can be
    changed only in the file or by importing JSON.
  - Scripts and other files that the system could start are opened in Notepad or TextEdit when the
    editor is "Default".
  - Links in a skill folder are listed but cannot be opened, changed or deleted.
- **`putio`**: stream links and VLC for a transfer or a history entry are one step away, behind
  "Show File". The original asks put.io about every row for them.
