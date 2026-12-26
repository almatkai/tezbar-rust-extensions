# Developer tools 01

Rust ports of 7 extensions for code, GitHub and notes.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `hypersonic` | `index`, `active-todos` | Secret of a Notion internal integration, and a task database shared with it | The first start asks which database and which properties to use. A task can be typed in one line: `Call Ann friday at 3pm #project @person l:label /status`. `active-todos` is a menu bar item. |
| `github-copilot` | `view-tasks`, `create-task`, `assign-issue`, `copilot-usage`, `github-copilot-tasks` | GitHub personal access token of an account with Copilot | The log of a running task is renewed every 5 seconds. `github-copilot-tasks` is a menu bar item. |
| `github-for-enterprise` | `issues-create`, `issues-open`, `issues-search`, `prs-open`, `prs`, `search-repositories`, `notifications`, `unread-notifications` | Address of the server, username, access token | `unread-notifications` is a menu bar item. |
| `codesnap` | `index` | None | Opens the code from the clipboard in the CodeSnap.dev editor. |
| `prettier` | `formatJavaScript`, `formatTypeScript`, `formatJSON`, `formatCSS`, `formatHTML` | None | Formats without Node.js. Reads the Prettier settings in the home folder. |
| `znotch` | `hide`, `show`, `toggle` | The zNotch app | macOS only: the app exists only there. |
| `mem` | `index` | Mem API key | Saves a note through the current Mem API. |

On Windows a menu bar item is an icon in the notification area.

## Changes

- `mem`: the address the original used answers HTTP 410 (gone), so notes go to `POST /v2/notes`.
- `github-copilot`: an issue is assigned to Copilot in addition to the people it already has. The
  original replaced them.
- `hypersonic`: "Done" goes before other finished statuses such as "Canceled" when a task is
  completed. A date typed without a time stays a day; the original saved a time with it.
- Closing, reopening and merging, marking all notifications as read and deleting a task ask first.
  "Cancel" is the default answer.
- A change is sent once and never repeated. Only reads are repeated, once, after HTTP 429, 502, 503
  or 504.

## Secrets

- The access token a menu bar item works with is encrypted for the current user on Windows (DPAPI)
  and kept in the login keychain on macOS. "Remove This Item" deletes it. All other keys stay in the
  settings of Tezbar.
- Tests check that no token is in a view, a host call or a readable file.
- Text from GitHub is shown without HTML, and its pictures become links, so opening an issue or a log
  loads nothing.

## Gaps

- Tested against the local fixture server only, never with a real account.
- `github-copilot`, `hypersonic`: the originals sign in through applications that belong to Raycast.
  Here the user pastes a token.
- `github-copilot`: logs, custom agents and the list of models come from an address GitHub does not
  document. It may refuse personal tokens. Then the log is replaced by a hint to open the task in the
  browser, custom agents are not offered, and only "Auto" and GPT-5.3-Codex can be chosen. GitHub has
  retired the other models that it documents for tasks.
- `github-copilot`: the original also offers Copilot models to Raycast AI, and has "Refresh AI
  Models". Tezbar has no place for that.
- `github-for-enterprise`: "Unsafe HTTPS" (certificates the server signed itself) was not tried with a
  server. Issue forms written in YAML are not offered, only Markdown templates.
- The menu bar items keep the settings they were started with. After a change in the settings, run the
  command again.
- `mem`: the current Mem API has no fields for a later date, "read" or "archived", so these options
  are gone.
- `codesnap`: a link holds about 2000 characters on Windows and 4000 on macOS. Longer code goes to the
  clipboard, and a message asks the user to paste it.
- `prettier`: the output is compared with recorded results of Prettier 2.8.8 (`tests/prettier-*.txt`).
  Known differences: Flow's `?type` cannot be read, so such code is refused and the clipboard stays as
  it was; `URL(` in CSS becomes `url(`. Other rare code may be laid out differently. `quoteProps:
  consistent` works like `as-needed`. Settings written in JavaScript and `overrides` are not read.
- `hypersonic`: dates are understood in English. Avatars and pictures of projects are not shown.
- `znotch` was tested on a Mac without the app: the tests check the links it opens, not that zNotch
  reacts to them.
- AI tools are not included.
