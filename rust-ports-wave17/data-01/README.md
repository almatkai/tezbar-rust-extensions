# Data 01

Rust ports of 11 extensions for reference data, sport, Ethereum, OBS and small texts.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `pokedex` | `pokemon`, `regional_pokedex`, `type_chart`, `weakness`, `ability`, `nature`, `move`, `item` | None | Data comes from PokéAPI when it is needed and is kept for the days chosen in the settings. Profiles lead to entries, forms, learnsets and places. |
| `google-books` | `index` | Own Google Books API key, see Gaps | List, covers, or covers by category. Covers can be saved to Downloads or copied. |
| `workouts` | `workouts`, `createActivity`, `leaderboard`, `routes`, `menubar-totals`, `calculator` | An own Strava application, then sign-in in the browser. `calculator` needs none | Splits, GPX and TCX files, totals in the menu bar. |
| `ethereum-utils` | `convert-decimals`, `checksum-address`, `search-chains`, `decode-function-signature`, `decode-event-topic`, `decode-abi`, `encode-abi`, `resolve-name`, `etherscan` | None | Units are converted exactly. ABI and checksums are worked out on this computer. ENS names are read through public servers. |
| `proton-version` | `proton-version`, `proton-version-beta`, `proton-version-bridge` | None | If one product does not answer, the others are still shown. |
| `obs-control` | `set-scene`, `toggle-stream`, `start-stream`, `stop-stream`, `toggle-virtual-cam`, `start-virtual-cam`, `stop-virtual-cam`, `toggle-recording`, `start-recording`, `stop-recording`, `toggle-pause-recording`, `pause-recording`, `resume-recording`, `toggle-studio-mode`, `toggle-scene-items`, `toggle-replay-buffer`, `start-replay-buffer`, `stop-replay-buffer` | WebSocket server turned on in OBS, its password in the settings | Starts OBS when it is not running, except for commands that stop, pause or resume. |
| `monkeytype` | `index` | None | Opens pages in the browser. |
| `git-branch-name-generator` | `index` | None | Copies the name. |
| `stoicquotes` | `index` | None | Quotes come from `stoic.tekloon.net`. |
| `say-no-to-notch` | `toggle`, `disable`, `enable` | The app Say No to Notch | macOS only. |
| `duckduckgo-email` | `index` | Token of DuckDuckGo Email Protection | Makes one address per run and copies it. |

## Changes and questions

- Going live, stopping any output in OBS, adding an activity to Strava and signing out ask first.
  "Cancel" is the default answer. After the answer, OBS is asked for its state again.
- A change is sent once and never repeated. Only reads are repeated, at most twice, after HTTP 429,
  502, 503 or 504.

## Secrets

- The Strava sign-in is encrypted for the current user on Windows (DPAPI) and kept in the login
  keychain on macOS. "Sign Out" deletes it. The other keys stay in the settings of Tezbar.
- The password of OBS is never sent; OBS gets a proof made from it.

## Gaps

- `workouts`: Strava needs an own application, and creating one needs a paid subscription. Strava
  removed the members and activities of clubs from its API, so `leaderboard` lists the clubs and
  opens the leaderboard on the website. There are no maps, because the original drew them through a
  server of Raycast.
- `google-books`: without a key, searches share a public quota. It was used up when checked.
- `stoicquotes`: the service of the original was switched off by its owner. The new one also has
  modern authors; the command asks up to four times for a Stoic and then shows what it got.
- `obs-control`: `ws://` addresses only, no `wss://`.
- `ethereum-utils`: encoding an event gives the data and the first topic, not the indexed values.
- `pokedex`: with official pictures, some forms are left out because no picture of them exists.
- `menubar-totals`: changed settings reach the item when its command is run again.
- Unit and protocol tests passed on macOS (in a sandbox) and on Windows, against local stand-ins for
  the services, OBS and the app. Nothing was tried inside Tezbar itself.
- Never tried with a real Strava, Google Books, or DuckDuckGo account, a running OBS, or the app Say
  No to Notch. The public services were asked a few times without credentials.
- AI tools are not included.
