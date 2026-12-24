# Infrastructure

Rust ports of five extensions that act on production systems.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `bitbucket` | `searchRepositories`, `searchMyOpenPullRequests`, `searchAllPullRequests`, `notifications` | Workspace, account email, Atlassian API token with Bitbucket scopes | Pipelines, favourites, approve, request changes, decline. `notifications` is a menu bar item, renewed every 30 minutes. |
| `cloudflare` | `view-sites`, `view-zone-analytics`, `view-zone-settings`, `view-ssl-certificates`, `search-dns-records`, `quick-create-dns-record`, `dns-toolkit`, `purge-cache`, `view-pages`, `view-deployments`, `view-members`, `view-audit-logs`, `view-workers`, `view-worker-routes` | API token | One API client reads the response envelope, pages and errors for all commands. Zone files are exported to Downloads. |
| `laravel-forge` | `index`, `check-deploy-status` | Forge API token (v2), optionally one for a second account | Sites, deployments, logs, services. `check-deploy-status` is a menu bar item, renewed every 10 seconds. |
| `proxmox` | `index`, `storage`, `manage-servers` | Address, token ID and token secret of a server | Several servers; machines and storage are renewed every 5 seconds while open. |
| `uploadthing` | `upload-files`, `upload-from-clipboard`, `list-files` | V7 token | Files are streamed from disk, three at a time. |

## Changes to a service

- Every change except starting a Proxmox machine asks first and names its target.
- A change is sent once. Only reads are repeated, at most twice, after HTTP 429, 502, 503 or 504.
- If no answer arrives, the message says that the change may still have happened.

## Secrets

- No token is shown, logged or put into a menu bar lease.
- The two menu bar items need the token after a restart. On Windows it is stored encrypted for the
  current user (DPAPI). Elsewhere it stays in memory, and the menu asks to run the command again.
- Servers added in Proxmox's `manage-servers` keep their secret the same way on Windows. Elsewhere
  it is in the extension's private store file, unencrypted.

## Certificates

Proxmox certificates are always checked. The original extension has no setting to turn that off,
so there is none here. A certificate trusted by the operating system is accepted, so a server with
its own certificate works after its `pve-root-ca.pem` is installed there. A test checks that a
server with an unknown certificate gets no request.

## Gaps

- Tested against the local fixture server only, never with a real account.
- macOS code is included but was not compiled or run.
- `cloudflare`: no browser sign-in, because that belongs to a Raycast application. A token is needed.
- `uploadthing`: only copied files are read from the clipboard, not copied images or text. The
  Windows clipboard code was compiled but not run, because tests must not read the real clipboard.
- `laravel-forge`: "Manage Servers" in the menu opens the list, not a single server.
- Changed settings reach a menu bar item when its command is run again.
- AI tools are not included. The setting `laravel_forge_ai_protected_values` has no effect.
