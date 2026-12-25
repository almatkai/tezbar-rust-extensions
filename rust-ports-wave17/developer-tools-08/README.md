# developer-tools-08

Five Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-08`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `atlassian-data-center` | `confluence-search-content`, `confluence-search-user`, `confluence-search-space`, `jira-search-issue`, `jira-board-view`, `jira-worklog-view`, `jira-notification-view`, `jira-manage-field` | Address and personal access token of your own Jira, Confluence or both | A token goes only to the address it was set for; redirects are not followed. Every change is sent once. Worklogs need the Tempo Timesheets plugin, notifications the in-app notifications plugin. |
| `context7` | `search-libraries`, `my-libraries`, `search-documentation`, `my-snippets` | None; an API key raises the request limit | |
| `quick-git` | `quick-git`, `set-repo` | `git`, and the folder with your repositories in the settings | Resetting files, force-pushing and deleting branches or worktrees name their target and ask. Git gets argument lists, never a shell line. |
| `project-companion` | `index` | None | Projects stay on this computer. Deleting asks first. |
| `quicksnip` | `find-snippet` | None | Snippets are kept for a day. |

Nothing was dropped, and all five run on macOS and Windows.

## How it was tested

The protocol tests use temporary folders, a fake `git` program, and a small local server in place of
Jira, Confluence, Context7 and QuickSnip. The test build cannot reach the real ones.

The addresses that `context7` and `quicksnip` read were also requested by hand and answered in the
form the ports expect.

## Gaps

- **Never tried for real:** a real Jira, Confluence, Tempo or notifications plugin, a real `git`, a
  Context7 API key, and the answers of a real AI. The Jira and Confluence answers in the tests follow
  what the original reads.
- **`quicksnip`**: the original's server, `api.quicksnip.dev`, has no DNS address any more. The port
  reads the same collection from the project's own site, `www.quicksnip.app`.
- **`context7`**: "Create Quicklink" opens the library's web page. The original opens its own command,
  and Tezbar has no links to extension commands. The setting for detailed logs is left out.
- **`atlassian-data-center`**
  - People, projects and issue types have no pictures.
  - Nothing is cached between starts, so the "Clear Cache" actions are gone.
  - The settings for working days per week and for debugging are left out; they had no effect.
  - Text counts as a complete JQL or CQL query only when it has the form of one. The original also
    sent some ordinary sentences as queries.
  - Searching for a bare number tries the first 200 projects. A list ends after 600 rows.
  - A time such as "1 30" is refused. The original logged 130 hours.
