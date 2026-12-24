# Wave 15: tasks

Ten extensions for tasks, habits, notes and bookmarks. Shared code is in `src/kit.rs` (screens, forms, failures), `src/time.rs` (dates and zones) and `src/vault.rs` (encrypted sign-in).

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `tasklink` | `issue_id_to_html_link`, `issue_id_to_markdown_link`, `open_selected_issues` | Tracker address with `$1`, number format | Works on the selected text. Opens at most 30 issues at once. A selection without issue numbers is left alone. |
| `atomtick` | `analog-clock`, `copy-atomic-time` | None | Asks `time.nist.gov`, then `pool.ntp.org`, over UDP port 123, at most every six hours unless you resync. Without an answer it says that it shows the system time. |
| `keeply` | `search-bookmarks`, `add-bookmark` | Sign in on the Keeply page, or paste an API key | The sign-in is encrypted with DPAPI on Windows and kept in the keychain on macOS. See Gaps. |
| `mnemosyne` | `mneme`, `quick-mneme` | API key, user name | **The service is gone.** See Gaps. |
| `notaday` | `search-entries`, `create-entry`, `manage-tags`, `manage-spaces`, `manage-channels` | API token | Deleting, inviting, removing members and creating an invite link ask first. |
| `kaneo-for-raycast` | `list-projects`, `create-task`, `notifications`, `my-tasks` | Server address, API key, workspace ID | Works with your own server, also over plain HTTP. Custom fields appear when a task is created from a project board. |
| `habitify-raycast` | `index`, `current-time-of-day`, `areas`, `today-stats` | API key | The last answers are kept and shown, marked as cached, when Habitify cannot be reached. Days follow UTC, as in the original. |
| `workflowy` | `search-nodes`, `quick-capture`, `quick-capture-advanced`, `add-to-today`, `open-bookmark`, `view-workflowy`, `browse-tags`, `complete-task`, `sync-now` | API key | Search, tags and tasks use a copy of the outline on this computer. Workflowy allows one full export per minute. |
| `singularityapp` | `home`, `add-task`, `zen-mode` | API token | Formatted notes are shown as Markdown. Saving a changed note stores it as plain text; an unchanged note keeps its formatting. |
| `dida365` | `add-task`, `tasks`, `today-tasks`, `postpone-task`, `clipboard-to-task` | API token, time zone | Reads dates in numbers and in Chinese (`明天上午9点`). Creates at most 100 tasks from the clipboard at once; lines that failed stay in the form. |

## Gaps

- **Mnemosyne:** `mnemos.xyz` and `www.mnemos.xyz` no longer resolve (NXDOMAIN from three resolvers) and the domain registry lists the domain as "client hold". Both commands are complete but can only report a connection failure until the domain is back.
- **Keeply sign-in:** Tezbar cannot receive the address that the browser is sent to at the end of the sign-in, so the user copies it into the form. The sign-in uses the client name and return address of the original extension; Tezbar has none of its own at Keeply. An API key works without this.
- **Forms do not react while you type.** In Notaday, choosing another Space shows its people, channels and tags after the first press of the save button. In Kaneo, custom fields are offered only from a project board, where the project is already known.
- **Workflowy:** the copy of the outline is a plain file in the data folder of the extension. The API key is not in it.
- **Not tested against real accounts.** Requests follow the original source code; the tests use synthetic servers. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- AI tools of the originals are not ported.

## Tests

`python rust-ports-wave15/tools/verify.py tasks` from the repository root.
