# travel-data

Thirteen extensions about travel, parcels, places and public data. One crate, one program per extension.

| Extension | Commands | Setup | Service |
| --- | --- | --- | --- |
| air-quality | `show-air-quality`, `air-quality-menu` | Token from aqicn.org, optional station | api.waqi.info |
| brand-dev | `retrieve-brands`, `retrieve-styleguides`, `take-screenshots` | Context.dev key | api.context.dev |
| email-verifier | `email-verifier` | none | websites.automizely.com (AfterShip) |
| ens-name-lookup | `index` | none | Public Ethereum servers, ccip-v3.ens.xyz |
| iata-code-decoder | `airports`, `airlines`, `aircraft` | none | The author's lists on GitHub |
| just-delete-me | `index` | none | JustDeleteMe list on GitHub |
| openweathermap | `weather` | Key with the One Call 3.0 subscription | api.openweathermap.org |
| package-tracker | `trackParcel` | 17TRACK key | api.17track.net |
| parcel-tracker | `track`, `myPackages` | none | apis.tracker.delivery |
| trackflight | `trackFlight` | RapidAPI key for AeroDataBox | aerodatabox.p.rapidapi.com |
| verify-number | `countries`, `validate-number` | APILayer key | api.apilayer.com |
| what-happened-today | `get-events-today` | none | api.wikimedia.org |
| zipcodebase | seven list commands, `get-remaining-requests` | Zipcodebase key | app.zipcodebase.com |

## Services that are gone (checked 24 December 2026)

- **parcel-tracker**: `delivery-tracker.kr` and `api.delivery-tracker.kr` do not exist in DNS any more. The port asks
  tracker.delivery instead. It has 42 couriers, fewer than the original, and other courier ids. Its version 1 needs no
  account, but its makers call it deprecated; it still answers. The manifest names the change.
- **iata-code-decoder**: `iata-code-decoder-api.timrogers.co.uk` refuses connections. The port downloads the lists that
  this server used from the author's MIT repository and searches them here by the same rule.
- **ens-name-lookup**: the server of the original, `eth.llamarpc.com`, answers 525. The port tries three others in turn.

## Notes

- `src/dataset.rs` keeps the downloaded lists (a day or a week) and shows the saved copy when a new download fails.
- `src/tray.rs` is the menu bar item. The preferences it needs after a restart, including the token, are in protected
  storage (`src/secrets.rs`): DPAPI on Windows, the login keychain on macOS. It refreshes every five minutes.
- 17TRACK answers only for registered numbers. The port registers a number, removes it again after its information has
  arrived, and never removes a number that the user registered elsewhere. The original removed every number at once,
  often before 17TRACK had an answer.
- brand-dev keeps results on this computer because requests cost credits. Removing one asks first, as does
  parcel-tracker.
- ENS records outside the chain are followed (EIP-3668) only through `https` and only for the ENS resolver itself.
- openweathermap shows times of the place, not of the computer, and converts metres per second to the km/h it prints.

## Gaps

- `get-remaining-requests` shows the number when it is run. The hourly change of its launcher subtitle is not possible.
- brand-dev uses the older endpoints of the original. The service says that they keep working for existing users.
- The app has no submenus, so "Copy Colors" and the like copy a whole part of a styleguide as JSON.
- email-verifier leaves out the sponsor link of the original.

## Not checked against the real service

Successful answers of brand-dev, openweathermap, package-tracker, trackflight, verify-number, zipcodebase and
air-quality with a personal token: no keys were available. Their shapes come from the original's types and the public
documentation; error answers were checked for real. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
