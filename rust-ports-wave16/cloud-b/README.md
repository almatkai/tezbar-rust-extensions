# Cloud B

Rust ports of thirteen extensions for cloud hosting, DNS, code hosting, self-hosted servers and product notes.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `bitbucket-search-self-hosted` | `searchRepositories`, `searchMyOpenPullRequests` | Server address, access token | Loads up to 25 pages of 200 rows and searches them locally. |
| `digitalocean` | `search-container-registry`, `search-databases`, `search-domains`, `search-droplets`, `search-kubernetes-clusters`, `search-projects`, `search-app-platform` | API token | Read-only, except that `search-domains` creates A, CNAME, MX, TXT and SRV records. |
| `e2b` | `run-code` | API key (new setting) | Creates a sandbox, runs one line of Python, copies the output and deletes the sandbox. |
| `github-codespaces` | `open-codespace`, `active-codespaces` | Token with the codespace scope | Opens in VS Code or the browser, or copies the SSH command. `active-codespaces` is a menu that refreshes every minute. |
| `heroku` | `apps` | API key | Builds, build logs, app logs and config vars; changes and deletes config vars. |
| `hugging-face` | `searchModels`, `searchDatasets` | None | History and favorites, kept apart for models and datasets. |
| `nextcloud` | `search`, `favorites`, `activity`, `deck`, `notes` | Server address, user name, app password | Read-only. The last three need the Nextcloud app of that name. |
| `nextdns` | `allowlist`, `denylist`, `logs`, `status` | API key, profile ID; none for `status` | Adds, switches and deletes domains, also from a log entry. |
| `porkbun` | `domain-pricing`, `ping`, `create-dns-record`, `edit-dns-record`, `delete-dns-record`, `retrieve-dns-records`, `retrieve-ssl-bundle`, `retrieve-all-domains`, `retrieve-account-balance` | API key and secret key; none for `domain-pricing` | Name servers and URL forwarding are below `retrieve-all-domains`. |
| `productboard` | `notes`, `objectives` | API token | Adds notes written in Markdown and copies the link of a new one. |
| `raycast-fly` | `index` | Token, old or new format | Restarts the machines of an app one after another. |
| `render` | `view-services` | API key | Asks again every 5 seconds while something is being deployed. Pins are kept by the extension. |
| `shlink` | `shorten-url`, `list-shortened-urls` | Server address, API key | QR codes are drawn by the extension. |

`src/kit.rs` holds what the thirteen share: the stack of screens, paging, error pages, confirmations.
`src/tray.rs` and `src/vault.rs` serve the menu of `github-codespaces`.

## Changes to a service

- Everything that deletes, stops, restarts or replaces something asks first and names its target. So
  does a new Productboard note, because the whole workspace sees it.
- Submitting a form that only adds something (a DNS record, a short URL, a config var, a forwarding, a
  domain on a list) does not ask again. Switching a NextDNS domain off or on does not ask either.
- A change is sent once. Only reads are repeated, at most twice.

## Secrets

- No key or password is in a view, an error or a plain file. Values of config vars, environment
  variables and database passwords are hidden on screen and reach the clipboard only by an action that
  says so. The same goes for the private key of a Porkbun certificate.
- For the menu to come back after a restart, `github-codespaces` saves its settings: encrypted for the
  current user (DPAPI) on Windows, in the login keychain on macOS.
- With an `http://` address, the keys for Bitbucket, Nextcloud and Shlink travel unencrypted.

## Gaps

- Tested against the local fixture server only, never with a real account or a real Bitbucket, Nextcloud
  or Shlink server.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- `e2b`: the original sends the code to a server of Raycast that pays for the sandbox. This asks E2B
  directly, so it needs a key of the user, and E2B bills that account. The names of the template and
  its port come from the E2B documentation. Pictures that the code draws are not shown.
- `nextdns`: `status` shows a notice when it is run. The original also changes the subtitle of the
  command every five minutes; that is not included.
- `porkbun`: `ping` answered without keys when tried, so a success does not prove that the keys work.
- `heroku`: logs are fetched every 10 seconds, the last 200 lines at a time, and not streamed. The log
  of a running build appears when the build is done.
- `github-codespaces`: creating a codespace opens github.com, as in the original. VS Code, its
  Codespaces extension and the `gh` program are not checked for.
- `render`: the state of the last deploy is shown for the first 60 services.
- `shlink`: times are typed as `2027-03-31 18:00`.
- Very long lists are cut and say so.
- AI tools are not included.
