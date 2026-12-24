# Jira and GitLab for Tezbar beta.24

Two Rust process packages preserve the pinned Store command names, modes and launch arguments. Both target the beta.24 process and native view contract at Tezbar commit `03cc540`. The source pins record the Store UUIDs, upstream commits and manifest hashes. [Source pins](source-pins.json)

| Store identity | Native ID | Commands |
| --- | --- | --- |
| [Jira](https://www.raycast.com/raycast/jira) | `com.tezbar.native.jira` | 9 views |
| [GitLab](https://www.raycast.com/tonka3000/gitlab) | `com.tezbar.native.gitlab` | 20 views and 3 menus |

## Account setup

Open a command and choose **Configure Account**. Both packages verify the credential before saving it. Windows uses current-user DPAPI. macOS uses Keychain. Reopen **Configure Account** to replace or forget the saved token. Provider-side revocation is available on the provider's token management page.

- Jira Cloud requires the HTTPS `.atlassian.net` site, the Cloud ID from the site's `/_edge/tenant_info` page, your Atlassian account email, and a scoped API token. The worker verifies the Cloud ID and sends the token only to the Atlassian API gateway. Use the granular scopes listed for the endpoints you need. Setup uses **Get current user**. Browsing uses **Search for issues using JQL**, with additional read scopes for projects, filters, and any issue details you use. Creating issues, adding comments, changing status or priority, assigning and watching require the respective endpoint's write scopes. [Atlassian API tokens](https://support.atlassian.com/atlassian-account/docs/manage-api-tokens-for-your-atlassian-account/) · [Current user](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-myself/) · [JQL search and scopes](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-search/) · [Issue operations and scopes](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issues/)
- GitLab requires the HTTPS instance URL and your personal access token. Use `read_api` for browsing and `api` for writes. The instance may use a URL subpath. Requests use its configured origin and trusted TLS certificates. [GitLab REST authentication](https://docs.gitlab.com/api/rest/authentication/) · [Access token scopes](https://docs.gitlab.com/security/tokens/access_token_scopes/)

## Jira workflows

- Search by issue key, text, or explicit `jql:` query. Browse assigned open, reported, watched and recently updated issues, select a project for active sprints, and run owned or favorited filters. Open issues can be grouped by active sprint, other sprint, and backlog when Jira exposes its sprint fields.
- Create an issue by choosing a project and issue type. Tezbar renders Jira's supported create fields, including basic custom text, number, date and single-choice fields. The Jira browser form handles issue types with unsupported required fields.
- Read issue details and comments, follow parent and subtask links, open attachment listings in Jira, and copy keys, links, issue titles or formatted branch names. Add comments, assign or unassign, start or stop watching, and change status and priority. Editing the summary and description uses plain text.
- **Open Issue from Clipboard** reads an issue key and opens its native details. The optional **Jira Base URL** preference opens that site's issue page in the browser and can run before Cloud setup.

## GitLab workflows

- Find issues, merge requests, projects, groups and users. Browse assigned issues, authored or assigned merge requests, reviews, starred projects, group projects, and a project by ID. If your instance disables global issue search, choose **Search within a Project**.
- Open details, copy links, close or reopen issues and merge requests, add comments and todos, approve a merge request, or merge against the displayed source commit. Create issues and merge requests from the project picker. The status command sets, expires or clears your status.
- Browse recent activity, commits from recent push events, pipelines from up to 20 recent member projects, and the jobs in a pipeline. Cancel and retry pipelines from their details. **Epics** lists the selected group's epics. **Search Epics** looks for epics you authored in the selected group. The worker supports older instances through the REST epics endpoint and newer instances through the GraphQL work-items query, subject to tier and instance support. [GitLab epic migration](https://docs.gitlab.com/api/graphql/epic_work_items_api_migration_guide/)
- The three menu bar commands register independent durable menus. Merge requests refresh every five minutes. Issues and todos refresh every 15 minutes. Each menu can open its companion command, refresh, open a result in the browser, or turn itself off. Use the companion view to complete todos or act on merge requests and issues. The menu shows a bounded page of items. Windows displays tray counts in menu content.

## Parity gaps

- Jira uses scoped Cloud tokens. OAuth, Jira Server/Data Center API access, alternate browser selection, inline binary attachments, rich description editing, and specialized create widgets such as team and sprint pickers are outside this port. Jira may require its browser form for project-specific fields or transition screens.
- GitLab uses personal access tokens. OAuth, private CA or client certificate configuration, templates and dynamic people selectors on create forms, advanced search qualifiers, pinned items, cross-group epic aggregation, repository edits, job traces and artifacts, and richer review actions remain open. Provider tier, project settings, and token scopes affect what is available in the native views.
- The beta.24 local process package exposes the pinned ordinary launcher commands. Raycast AI tools are outside these packages.

## Local validation

`tests/protocol.py` runs actual workers and checks their beta.24 JSONL contract using synthetic data, loopback provider endpoints, and mocked desktop effects. The fixture variant refuses provider requests without an explicit IPv4 loopback target. Tests cover all 32 command IDs, credential masking and restart persistence, pagination, native host calls, durable tray activation, confirmed writes, cancellation, and redirect rejection. Production smoke uses mocked desktop services and makes zero provider requests.

```powershell
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
cargo test --offline --locked -j 1
cargo build --offline --locked -j 1 --features fixture-network
python tests/protocol.py --bins target/debug
cargo build --offline --locked -j 1
python tests/protocol.py --bins target/debug --production-smoke
```

Use the same `--bins` path as the Cargo target directory when reusing a cache. Package empty source manifests with the production executables and resources for beta.24 local ZIP import. The fixture executables are for the loopback tests. Desktop import, desktop presentation, macOS Keychain, and live provider authentication still require acceptance.

[Windows validation and production hashes](validation.json)
