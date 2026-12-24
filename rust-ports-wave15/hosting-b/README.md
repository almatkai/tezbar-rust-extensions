# Hosting B

Rust ports of ten extensions for hosting, DNS, backups, monitoring and Microsoft tenants.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `microsoft-tenant-id` | `find-tenant-id`, `resolve-from-clipboard`, `lookup-by-tenant-id` | None; `lookup-by-tenant-id` needs a work or school sign-in, except for personal account tenants | Looks up to 50 domains at once in the commercial, US government and China clouds. Keeps the last 25 finds. |
| `desec` | `domain-management` | API token | Domains, record sets and zone files; creates and deletes both. |
| `dreamhost` | `manage-dns-records` | API key of the current API | Adds A, AAAA and TXT records and deletes records. Waits up to about 20 seconds for a change to finish. |
| `vanguard-backup` | `search-backup-destinations`, `search-backup-tasks`, `search-remote-servers` | Server address, API token | Lists and adds. Self-hosted. |
| `gatus-status` | `list-statuses` | Server address, optionally a bearer token | Asks again every 30 seconds. A failed automatic check keeps the list. |
| `uploadkit` | `upload-image` | API key | One image of up to 200 MB. The API key is not sent to the storage. |
| `spinupwp` | `spinupwp-dashboard`, `spinupwp-servers`, `spinupwp-sites`, `spinupwp-events`, `spinupwp-accounts` | API token, or accounts added in the extension | Restarts, cache clearing, file permissions, Git deployments, deletion of sites. |
| `deployhq` | `searchProjects` | API key, account name, user name | |
| `cpanel` | `email-accounts`, `domains`, `databases`, `files`, `account`, `ftp-accounts`, `api-tokens` | Address with port, user name, API token | Creates email accounts, FTP accounts, DNS records and API tokens; changes the password. |
| `paymenter` | `invoices`, `tickets`, `users` | Server address, API key | Creates users. Self-hosted. |

`src/kit.rs` holds what the ten share: the stack of screens, paging, error pages, confirmations.

## Changes to a service

- Everything that deletes, revokes, restarts or deploys asks first and names its target. Clearing a
  cache does not ask. Deleting a SpinupWP site also needs its domain typed in.
- A change is sent once. Only reads are repeated, at most twice.

## Secrets

- No token or password is in a view, an error or a plain file. Two things go to the clipboard: a new
  cPanel API token, because cPanel shows it only once, and the sign-in code of Microsoft.
- SpinupWP accounts and the Microsoft sign-in are saved by the extension: encrypted for the current
  user (DPAPI) on Windows, in the login keychain on macOS.

## Gaps

- Tested against the local fixture server only, never with a real account or a real Vanguard, Gatus,
  Paymenter or cPanel server.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- `dreamhost`: the API that the original used is no longer offered, so this speaks the current one.
  Old keys do not work. The current API has no comments on records and creates only A, AAAA and TXT
  records.
- `microsoft-tenant-id`: the original signs in through raycast.com. Here the user enters a code at
  microsoft.com instead. A sign-in with a real account was not completed. An app registration of the
  user's own must allow public client flows.
- `gatus-status`: the original's Raycast widgets are not commands and are not included.
- `vanguard-backup`: the project is archived. Its server refuses the type "DigitalOcean Spaces", so
  the form offers "Custom S3" for that, and it takes only IP addresses for servers.
- Long lists are cut and say so: 2,000 rows in `paymenter`, 1,000 in `vanguard-backup`, 5,000 in
  `desec`, the latest 250 events in `spinupwp`.
- AI tools are not included.
