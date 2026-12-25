# Web 01

Rust ports of 13 extensions for LeetCode, social and Ethereum profiles, website statistics, Quip and
small random things.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `leetcode` | `daily-challenge`, `problem-search`, `random-problem`, `user-profile`, `potd-menu-bar` | None. A username for the menu bar status | Reads the public service without signing in. Ratings come from the zerotrac project. |
| `at-profile` | `open-profile`, `quick-open`, `find-profile`, `manage-apps`, `history`, `export-apps`, `import-apps` | None | Find Profile asks the sites from this computer. Apps and history can be exported as YAML and merged on another computer. |
| `web3-profile` | `search-web3-profile` | None | Names come from the public ENS index, records from a public Ethereum server. |
| `plausible-analytics` | `index` | Plausible API key; the address of an own server if there is one | Last 30 days for each website that was added. |
| `random-text-picker` | `index` | None | The list lives as long as the window, as in the original. |
| `random-color` | `random-color`, `select-color` | None | Pastel colors. |
| `ray-clicker` | `index` | None | Rules, prices and numbers of the original. The game is saved every few seconds and when the window closes. |
| `quip` | `search` | Quip access token | The preview shows the pictures of a document. |
| `masked-link-generator` | `index` | None | Copies an ordinary Markdown link, `[title](<url>)`. |
| `no-as-a-service` | `random-no` | None | Reasons come from `naas.isalman.dev`. |
| `random-us-phone-number` | `index` | None | "Include Area Code" adds `+1`, as in the original. |
| `roll-d20` | `index` | None | |
| `cuid-generator` | `generate` | None | Ids of the first CUID format. |

`storytime` was dropped: its own source only says that it is deprecated.

## Behaviour to know

- Random values come from the secure random source of the system.
- Find Profile downloads the site list that the original extension publishes, once, at first use.
  "Update Catalog" builds a newer one from the Sherlock project and tests every site from this
  computer, which means several requests to each of a few hundred sites.
- Find Profile sends the name that is looked for to every site it asks.
- Debug Logging of `at-profile` writes the addresses it asks, with the name in them, to the error
  output. It is off by default.
- Only reads are repeated, at most twice, after HTTP 429, 502, 503 or 504.
- Deleting custom apps, history entries, favorites, a whole list or the saved game asks first.

## Secrets

- The Plausible key and the Quip token stay in the settings of Tezbar and are sent only to the server
  that is set there. The Quip token is also used for pictures of the document on that same server.

## Gaps

- `random-text-picker`: no sound and no two-second animation before the winner.
- `random-color`: "Random" and "Saturated" are marked "coming soon", as in the original, and show
  pastel colors.
- `random-us-phone-number`: only geographic area codes of the states and Washington, D.C.
- `web3-profile`: names are normalised with IDNA, not with the full ENS rules, so some names with
  emoji or rare characters may not be found.
- `potd-menu-bar`: a changed username reaches the item when the command is run again. The icon stays
  the same; a solved challenge shows ✓ as the title.
- `at-profile`:
  - Import Apps does not take over the file selected in Finder or Explorer.
  - The platform of a custom app is detected when the app is saved, not while the form is filled in.
  - The command Export Apps only says where the file is. "Show in Folder" and "Copy Path" are offered
    when the export is started from Manage Apps.
- Unit and protocol tests passed on macOS and on Windows, against local stand-ins for the services.
  Nothing was tried inside Tezbar itself.
- Never tried with a real Plausible or Quip account. The public services were asked a few times
  without credentials to see the shape of their answers. "Update Catalog" was never run against the
  real sites.
- AI tools are not included.
