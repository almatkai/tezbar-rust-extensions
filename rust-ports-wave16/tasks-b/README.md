# Wave 16: tasks-b

Thirteen extensions for tasks, time tracking, issues, checklists and notes. Shared code is in `src/kit.rs` (screens, forms, requests, failures), `src/time.rs` (dates), `src/vault.rs` (encrypted keys) and `src/google.rs` (Google sign-in).

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `checklist` | `show-checklists` | None | Kept on this computer. New Checklist fills itself from a shared checklist on the clipboard. When the last task is completed the checklist starts anew and can be copied as Markdown or for Jira. |
| `clockify` | `index`, `clockifymenu` | API key, region | The menu shows the running timer, or up to five recent ones to start again. It is asked for every minute and redrawn every ten seconds. |
| `everhour` | `index`, `recentTasks`, `currentTimer` | API token | `currentTimer` says what the timer does, and starts or stops it only when asked. |
| `google-calendar-quickadd` | `create-event`, `select-default-calendar` | Own Google OAuth client of the type "Desktop app" (new setting `googleClientId`), then sign in from Select Default Calendar | The AI of Tezbar reads the typed text. The answer is checked before anything is sent. |
| `jira-time-tracking` | `index`, `viewLoggedTime` | Address, user name, API token (Cloud) or personal access token (Server) | Cloud uses REST API 3, Server version 2. A complete key such as `AB-12` finds an issue in any project. An unchanged comment keeps its formatting. |
| `jira2git` | `transform` | Domain, user name, API token | Letters of every alphabet stay in the branch name. |
| `outline-document-search` | `search-outline-documents`, `manage-outline-instances` | Address and API key per wiki, typed in the command | Addresses and keys are encrypted with DPAPI on Windows and kept in the keychain on macOS. A changed address needs the key again. |
| `plane` | `create-work-item`, `search-work-items`, `search-projects` | API key; addresses for an own server | Asks for the short name of the workspace once and remembers it for this key. |
| `project-hub` | `manage-projects` | None | Kept on this computer. Asks before it opens more than five links at once. |
| `redmine` | `open-issues`, `created-by-me`, `issue` | Address, API key | Works over plain HTTP and below a path. |
| `shortcut` | `assigned-stories`, `show-iterations`, `show-epics`, `create-story`, `search-stories` | API token | Saving a story sends only what was changed. |
| `simple-memo` | `create-memo`, `search-memos`, `quick-memo` | None | Kept on this computer. |
| `taskplane` | `browse-tasks`, `create-task`, `sign-out` | Email and password | **The service is gone.** See Gaps. |

## Gaps

- **Taskplane:** checked on 24 December 2026, `supertasks-api.fly.dev` (the server of the original extension) and `app.taskplane.app` do not resolve, and `taskplane.app` shows only a placeholder page. The commands are complete and tested with a synthetic server, but nobody can sign in until the service is back. The sign-in form says so.
- **Plane sign-in:** the original can also sign in through a server of Raycast. That is not available to Tezbar, so an API key is required, and the workspace has to be typed because an API key does not name it. Plane gets descriptions as HTML; paragraphs, headings and lists are converted, other Markdown stays as typed.
- **Google sign-in:** the client of the original belongs to its author, so everybody needs their own. `create-event` cannot open the sign-in, because it has no view; it names the command that can.
- **Everhour `currentTimer`:** the original runs every minute and writes the state of the timer below the command's name. Tezbar cannot change that text, so the state is the answer of the command.
- **Clockify menu:** after a restart of Tezbar the menu asks to open a Clockify command once, because the API key is not stored for the background. Windows shows the timer in the tooltip and the menu, not beside the icon.
- **Project Hub:** links have an icon in the color of the project, not the icon of the site. The original asks Google for it, which tells Google every address, also private ones.
- **Forms do not react while you type.** In Clockify, Plane and Jira the project is chosen on a screen of its own, before the form.
- **Not tested against real accounts.** Requests follow the original source code; the tests use synthetic servers. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- AI tools of the originals are not ported.

## Tests

`python rust-ports-wave16/tools/verify.py tasks-b` from the repository root.
