# Cloud hosts

Rust ports of ten extensions for servers, databases, domains and certificates.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `hetzner` | `manageServer`, `addProject`, `manageProject` | A project added in the extension: name, project ID, API token, permission | Power on, reboot, shut down, power off. The state is renewed every 3 seconds, but only while an action is running. A "read" project offers no power actions. |
| `sevalla` | `search-databases`, `search-static-sites` | API key, company ID | Database details, creation and deletion; sites with their deployments. Passwords are hidden until asked for. |
| `daytona` | `create-sandbox`, `run-code`, `create-snapshot`, `instant-sandbox`, `read-documentation`, `open-dashboard`, `web-terminal`, `manage-sandboxes` | API key, optionally the address and target | `run-code` deletes its sandbox afterwards, also after an error, and names it if that fails. |
| `alwaysdata` | `domains`, `emails`, `sites`, `tokens` | API token | Adds and deletes domains and DNS records, deletes tokens. |
| `virtfusion` | `manage-panels` | A panel added in the extension: address and API token | Servers, tasks, boot order, SSH keys. Self-hosted; the panel is tested before it is saved. |
| `freedns` | `dns-records` | User name and password | Lists and updates dynamic records. Update keys never leave the extension, except to `afraid.org`. |
| `infisical` | `manage-projects` | Address, organization ID, client ID and client secret of a machine identity | Folders and secrets of each environment; adds, edits, deletes, copies or saves them as `.env` in Downloads. |
| `prisma-postgres` | `create-prisma-postgres-database`, `list-databases` | None | Temporary databases (72 hours) with a page to claim them. One is created each time the command is opened. |
| `spaceship` | `check-domain-availability`, `manage-domains` | API key and secret | DNS records, nameservers, transfer lock, auth code. |
| `zerossl` | `manage-certificates`, `validate-csr` | Access key | Shows certificates and their verification. A private key pasted by mistake is refused and not sent. |

`src/kit.rs` holds what the ten share: the stack of screens, paging, error pages, confirmations.

## Changes to a service

- Everything that deletes, stops, archives or unlocks asks first and names its target. So do new
  nameservers, a changed boot order and a DNS record that replaces conflicting ones.
- A change is sent once. Only reads are repeated, at most twice.

## Secrets

- No token or password is shown unless the user asks for that value, and none is in an error.
- Hetzner tokens, VirtFusion tokens and the connection strings of `prisma-postgres` are saved by the
  extension. On Windows they are encrypted for the current user (DPAPI). Elsewhere they are in the
  extension's private store file, unencrypted.
- The Infisical access token is kept in memory only.
- The access key of ZeroSSL and the login hash of FreeDNS are part of the request address, because
  those services accept nothing else. They are kept out of messages.

## Gaps

- Tested against the local fixture server only, never with a real account. Without an account it
  was checked only that the services still answer; VirtFusion has no public address to ask.
- macOS code is included but was not compiled or run.
- `infisical`: the setting `disableTokenVerification` has no effect; nothing is verified locally.
- `spaceship`: A, AAAA, CNAME, MX and TXT records can be added, as in the original.
- `alwaysdata`: "Copy Key" appears only if the service sends the key. Its documentation says that
  happens only when a token is created.
- `prisma-postgres`: the list holds the 200 newest databases created here. Databases created with
  the Raycast extension are not imported.
- Lists show at most 1,000 entries and say so.
- AI tools are not included.
