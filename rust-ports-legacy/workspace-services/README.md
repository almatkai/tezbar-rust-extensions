# Workspace services Rust process ports

This lane contains four protocol-v1 Rust processes with 24 ordinary command IDs and modes. The pinned source manifests are under [upstream](upstream), and [source-pins.json](source-pins.json) records their source commits and SHA-256 digests. Each package directory contains an extension manifest and its pinned icon. The binaries for import are recorded in [windows-binaries.json](windows-binaries.json).

| Package | Commands | Supported workflows and parity gaps |
| --- | ---: | --- |
| Toggl Track | 9 | Shows current and recent time entries with configurable lookback. Creates running or completed entries, continues a previous entry, edits entries, deletes completed entries, and stops the current entry. Manages a local default workspace and lists, creates, renames, and deletes projects, tags, and clients. The 30-second tray shows the timer and can stop it. The form takes project IDs and comma-separated tag names. Upstream client and task selectors, client archiving, project settings and archiving, external scripts, and low-data/cache modes remain gaps. |
| Notion Page Search | 1 | Searches titles of pages shared with an internal integration, sorted by last edit, with pagination and actions to copy or open the page URL. The public API limits search to the integration's accessible pages. Workspace-wide content search, desktop routing, and visited markers remain gaps. |
| Confluence | 9 | Searches Cloud pages, blog posts, attachments, and people, lists recently viewed content, switches between two configured sites, and opens the pinned destinations and editors. Popular opens the Confluence For you page, where Atlassian shows the Popular feed. Inline popularity results, space and sort filters, richer previews, and account-driven site discovery remain gaps. |
| Zoom | 5 | Joins by meeting ID, creates and opens an instant meeting, schedules a meeting, and lists, edits, and deletes upcoming meetings. The 15-minute tray shows joinable meetings from the first upcoming page for the remainder of the local Monday-based week. Calendar integrations, invite delivery, recurring occurrences, advanced meeting settings, and first-party OAuth onboarding remain gaps. |

## Account setup

- **Toggl Track** uses the masked **Toggl API Token** preference with Toggl Track API v9 Basic authentication. The account's existing workspace permissions apply. [Toggl Track API v9](https://engineering.toggl.com/docs/)
- **Notion Page Search** uses the masked **Notion Integration Token** preference. The integration needs read access and must be connected to the pages that should appear. [Notion Search API](https://developers.notion.com/reference/post-search)
- **Confluence** uses the HTTPS atlassian.net site URL, the Atlassian account email, and the masked **Atlassian API Token** preference. The search requests use direct site REST endpoints with the user-owned token type documented for direct site Basic authentication. Both configured sites use the same credentials. Navigation and editor links use the browser session. [Atlassian REST authentication](https://developer.atlassian.com/cloud/confluence/using-the-rest-api/) · [Cloud search](https://developer.atlassian.com/cloud/confluence/rest/v1/api-group-search) · [For you and Popular](https://support.atlassian.com/confluence-cloud/docs/use-home-to-jump-into-work-and-see-whats-happening/)
- **Zoom** uses an existing activated account-owned Server-to-Server OAuth app. Enter its account ID, client ID, masked client secret, and the explicit host user ID or email. The app needs the account-scoped equivalents of list, read, create, update, and delete meeting permissions for those operations. Join by meeting ID uses the browser and needs no OAuth settings. [Zoom Server-to-Server OAuth](https://developers.zoom.us/docs/internal-apps/s2s-oauth/) · [Meetings API and scopes](https://developers.zoom.us/docs/api/meetings/)

## Local verification

From the repository root in PowerShell:

```powershell
$port = 'rust-ports-wave6/workspace-services'
$target = 'rust-ports-wave4/search-reference/target'
$env:CARGO_INCREMENTAL = '0'
cargo build --locked --offline -j1 --manifest-path "$port/Cargo.toml" --target-dir $target --features fixture-network --bins
python -B "$port/tests/protocol.py" --bins "$target/debug"
cargo build --locked --offline -j1 --manifest-path "$port/Cargo.toml" --target-dir $target --bins
python -B "$port/tests/protocol.py" --bins "$target/debug" --production-smoke
```

The Cargo dev profile disables debug information and incremental compilation. The MSVC linker suppresses PDB generation. Fixture binaries restrict HTTP to an explicitly configured IPv4 loopback origin. The JSONL suite launches the actual executables, checks the manifest inventories, and uses synthetic credentials, writes, and desktop effects. Production smoke uses offline command paths. Live account behavior, macOS builds, and desktop ZIP import are outside this verification.
