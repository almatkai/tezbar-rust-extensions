# Data 02

Rust ports of 11 extensions for monitoring, hosting, analytics, public data and small texts.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `better-uptime` | `monitors`, `add-monitor`, `monitor-current-tab`, `incidents`, `add-incident`, `heartbeats`, `add-heartbeat`, `on-call-schedule`, `switch-team` | Better Stack API token, optional team ID | Lists come with a side panel. `switch-team` needs a global token. |
| `monitor-mate` | `index`, `add-resource`, `check-status` | None | Connects to a port and keeps the last 30 checks. An alarm can be turned on. |
| `railway` | `railway-projects`, `railway-templates`, `railway-usage`, `railway-last-deploy` | Railway token and its type. Public templates need none | Services, deployments, logs, variables, domains and metrics are opened from a project. `railway-last-deploy` is a menu bar item. |
| `abstract-api` | `ip-geolocation`, `holidays`, `exchange-rates`, `company-enrichment`, `timezone`, `avatars`, `screenshot`, `scrape` | One key for each service | Pictures and pages are saved to Downloads. |
| `minion-ipsum` | `minion-ipsum` | None | Copies 1 to 200 paragraphs. The words are our own. |
| `james-webb-space-telescope` | `james-webb-space-telescope` | Own free key from jwstapi.com | The key built into the original belongs to its author and is not used. |
| `metabase` | `search-questions` | Server address and API key | Servers on the own network may use `http://`. |
| `firebase-import-export` | `firebase-export`, `firebase-import` | Service account file; a folder for exports | Uses the file format of the original. Imports the files selected in Finder or File Explorer. |
| `sec-filings-search` | `index` | None | 10-K and 8-K reports of a company. |
| `fathom-analytics` | `list-sites`, `create-site`, `delete-site`, `open-dashboard` | Fathom API token | |
| `papersize` | `papersize` | None | Works offline. |

## Changes and questions

- Railway: redeploying, restarting, removing and starting a deployment, deleting or overwriting a
  variable, saving one with a redeploy, and making a public address ask first. The question names
  the service and its environment. A new variable without a redeploy and a retried certificate do
  not ask.
- Better Stack: pausing, resuming and deleting, and resolving, reopening or deleting an incident ask
  first. Acknowledging an incident does not.
- Firestore: an import first asks which documents exist. The question says how many are written, to
  which project and collections, and how many are overwritten. Documents are written in groups of at
  most 300; each group is written completely or not at all. If one fails, the error says how many
  documents were written before it.
- Fathom: deleting a site asks first.
- "Cancel" is the default answer. A change is sent once and never repeated. Only reads are repeated,
  at most twice, after HTTP 429, 502, 503 or 504.
- SEC: requests name the program and no person. Opening a company takes at most three requests, one
  after the other.

## Secrets

- For the menu bar item, the Railway token is encrypted for the current user on Windows (DPAPI) and
  kept in the login keychain on macOS. "Remove This Item" deletes it. The other keys stay in the
  settings of Tezbar.
- Values of Railway variables are hidden until "Show Values" is pressed.
- Abstract API takes its key in the address. "Open in Browser" and "Copy Address with API Key"
  therefore hand over an address with the key, only when they are pressed.

## Gaps

- `monitor-mate`: the original checks every two minutes by itself. Tezbar does not run commands at
  an interval, so checks happen when `check-status` is run or a resource is saved.
- `railway`: a copied variable value stays in the clipboard history, because extensions cannot mark
  a copy as private. Lists refresh every five seconds instead of at once. The readme of a template
  opens on a screen of its own. After the token was changed, `railway-last-deploy` has to be run
  again.
- `better-uptime`: the timeline of an incident opens on a screen of its own. `monitor-current-tab`
  takes the page of the front browser window and offers no list of the other tabs.
- `sec-filings-search`: names are looked up through the ticker service of the original, a small
  private server. The number of the company comes from the search of the SEC itself.
- `firebase-import-export`: an export or import has at most four and a half minutes. JSON has no
  infinity and no "not a number"; such values become `null`.
- Unit and protocol tests passed on macOS (in a sandbox) and on Windows, against local stand-ins for
  the services. Nothing was tried inside Tezbar itself.
- Never tried with a real account of any of these services, a real browser tab or the real alarm
  sound. The public services were asked a few times without credentials. Abstract API's screenshot
  and scrape services did not answer properly then, but are still documented.
- Widgets and AI tools are not included.
