# Tasks for Todoist

Standalone Rust process extension for Tezbar 0.3.0-beta.24, based on Tezbar commit `03cc54055b87eba19073d6d3412e3f5a5aa18cae` and the Todoist source pin in [the wave 1 queue](../../rust-ports-wave1/queue.csv). The exact [pinned Raycast manifest](reference/package.json) is from commit `eb711e05870440e012d06bfeb43fea8c0319b9c4`. Its SHA-256 is `bde6c909d7b32bbcf3a6eefcf156dfc2a335ee99fc10e740797fe3ead989045a`. The port uses SDK commit `1a11afc14693cc6463e0b95ae7d61991b4a60427`. [Wave 1 evidence](../../rust-ports-wave1/music-productivity/EVIDENCE.md)

## Connect your Todoist account

1. In Todoist, open Settings → Integrations → Developer and copy your personal API token.
2. In Tezbar, open Settings → Extensions → Todoist. Paste it into the masked **Todoist Token** preference and save.
3. Reopen the command. If Todoist rejects a token, replace it in the same preference.

This is a self-use integration. The port sends the token as a bearer credential only to the fixed HTTPS Todoist API v1 origin in production. Tezbar beta.24 stores extension preferences in its local profile JSON. The password preference masks the value in the UI. The port writes only user and task IDs to its own focus-state file. [Todoist authorization](https://developer.todoist.com/api/v1/authorization.md)

Todoist documents HTTPS redirect URIs for production OAuth and allows localhost for testing. Public metadata-document OAuth also needs a publicly reachable HTTPS metadata URL and PKCE. This port uses the documented personal API token flow. OAuth registration, callback handling, and refresh are outside its current coverage. [Todoist authorization](https://developer.todoist.com/api/v1/authorization.md)

## Windows protocol coverage

| Pinned command | Verified behavior through the fake host and loopback HTTP server |
| --- | --- |
| `home` | Today and overdue, Inbox, Upcoming, completed tasks from a 30-day UTC window, cursor pagination, complete, reopen |
| `search` | Active tasks, projects, labels and comments. Search text events use a session snapshot. Task comments can be opened and added |
| `create-task` | Native form, project and section destination, due date, deadline, priority and labels, success feedback and optional window close |
| `quick-add-task` | Todoist Quick Add parser, required text, optional description and reminder request, optional window close |
| `create-project` | Personal project, optional parent, description, favorite and list or board view |
| `show-projects` | Project listing and active counts, project tasks, sections and project comments |
| `show-labels` | Personal labels and tasks matching a selected label |
| `show-filters` | Saved personal filters via a documented form-encoded Sync read, then REST filter evaluation |
| `menu-bar` | Menu payload, interval, upcoming-day preference, next-task title, focus action and refresh |
| `open-focused-task` | Account-scoped focus survives process restart. Opens the verified active task’s Todoist web URL through Tezbar |
| `unfocus-current-task` | Clears focus for the connected account |

The protocol fixture checks the production binary’s command registration against the pinned manifest. It runs the same extension and HTTP client code in a separate fixture binary that accepts only an IPv4 loopback address. It checks real request methods, paths, auth headers, URL encoding, form encoding and JSON bodies. It also tests stale actions, dismissed and confirmed task deletion, task edit and move, token rejection, account isolation, rate limits, duplicate cursors, blocked redirects, an unconfirmed write, and session disposal. [OpenAPI v1](https://developer.todoist.com/openapi.json) · [Sync overview](https://developer.todoist.com/api/v1/sync/overview.md) · [Saved filters](https://developer.todoist.com/api/v1/sync/filters.md)

## Remaining parity and acceptance gaps

- OAuth, the 29 upstream AI tools, shared focus labels, confetti, automatic creation of unknown Quick Add labels, and upstream toast shortcuts are outside this port. Focus is local to the account and Tezbar profile. Open Focus Task launches the web URL. Menu changes made in other sessions appear on manual or scheduled refresh.
- The port covers the main task, project, label and filter flows. It leaves out upstream management for collaborators, project and section edits and archiving, label and filter edits and favorites, and comment edits, reactions and file attachments. The task form uses explicit fields and Todoist’s due-date parser. It does not replicate the upstream form’s inline parsing, drafts, assignee controls, subtask controls, or reminder editor. Today and Upcoming use Todoist filters, so date grouping and assignment behavior can differ from upstream.
- REST v1 filter evaluation accepts a single expression. Comma-separated multi-list filters can still be opened in Todoist through the filter’s web link. Completed history is limited to 30 days. Views cap displayed lists at 120 rows and menu tasks at 30. Requests cap each pagination run at 32 pages and each response at 8 MiB. [Filter API](https://developer.todoist.com/openapi.json) · [Todoist filter syntax](https://www.todoist.com/help/articles/introduction-to-filters-V98wIH)
- The Windows standalone checks use synthetic credentials and loopback writes. Live provider behavior, installed beta.24 GPUI and tray behavior, Apple Silicon, signing and distribution remain unverified.

## Reproduce locally on Windows

The dev and test profiles disable incremental compilation and debug symbols.

```powershell
cargo test --locked --offline -j1
cargo build --locked --offline -j1 --examples --bins
python qa/protocol.py
```

The Windows run passed seven Rust tests and all 11 command protocol checks. The local production executable SHA-256 was `8d7486ab6a86d21a6dc18ebb1ff4dd81fefd8237d8d658e80e474e1be0436fab`. The shared checkout passed `pnpm typecheck` and `pnpm test` with a lane-local Vitest configuration and cache. Vitest reported 750 passing and three skipped tests.

The source manifest declares no published artifacts. This integration is independently maintained by Tezbar.
