# Home and transport

Rust ports of ten extensions for trains, bikes, cars, lamps, doors and waste collection.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `nmbs-planner` | `trainride` | None | Connections between two stations from iRail, with delays, platforms and changes. |
| `bikeshare-station-status` | `station-status`, `favorite-stations` | Region | Search, favorites, details. `favorite-stations` is a menu bar item; one station can be pinned to its title. |
| `spirii-go` | `my-chargepoint`, `nearby-locations` | Chargepoint ID; latitude and longitude for nearby locations | Status, prices by hour or quarter of an hour, cheapest times. |
| `tesla` | `viewCar`, `carStatus`, `viewCharges`, `viewDrives`, `tires`, `changeImage`, and 13 controls: `turnClimateOn`, `turnClimateOff`, `turnSentryOn`, `turnSentryOff`, `honk`, `fart`, `openChargeDoor`, `closeChargeDoor`, `startCharging`, `stopCharging`, `flashLights`, `startDefrost`, `stopDefrost` | Tessie API key, VIN | `viewCar` is renewed every 10 seconds while open. |
| `tesla-energy` | `view-solar-production`, `menu-bar-status` | An own Tesla developer application, then sign-in in the browser | Day, week, month and year with charts. `menu-bar-status` is a menu bar item. |
| `wled-controller` | `index`, `create-scene`, `set-scene` | Address of each device, entered in the extension | Power, color, effect, brightness; scenes over several devices. |
| `ring-intercom` | `unlock`, `authenticate`, `select-intercom` | Ring account, entered in `authenticate` | Two-step codes are supported. The password is not saved. |
| `yandex-smart-home` | `devices`, `scenarios` | Client ID of an own Yandex OAuth application, then sign-in in the browser | Devices by room, light settings, scenarios. |
| `bsr-entsorgung` | `search-waste`, `collection-calendar` | Street and house number for the calendar | Disposal guide and collection dates for Berlin. |
| `hue-palette` | `hue-palette`, `hue-generator`, `random-hue-generator`, `hue-generate-record` | None | Palettes, generator, history with stars, Tailwind 3 and 4 output. |

## Doors, cars and scenarios

- All 13 Tesla controls, the Ring door, Yandex scenarios and Yandex devices that open something
  (doors, gates, locks, curtains) ask first. "Cancel" is the default answer.
- Such a command is sent once and never repeated, also not by a refresh. Tessie is told to try once.
- If no clear answer arrives, the message says that the action may still have happened.
- Only reads are repeated, at most twice, after HTTP 429, 502, 503 or 504.

## Secrets

Sign-ins for Tesla, Ring and Yandex are encrypted for the current user on Windows (DPAPI) and kept
in the login keychain on macOS. Tests check that no token, password or code is in a view, a host
call or a readable file.

## Gaps

- Tested against the local fixture server only, never with a real account, car, door or lamp. The
  public services were asked a few times without credentials to check their answers.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- `tesla-energy`: the original signs in through an application that belongs to Raycast. Here an own
  Tesla developer application is needed. The day summary is calculated, not written by an AI.
- `tesla`: own simple drawings of the cars instead of the original pictures.
- `spirii-go`: the current position is not read on Windows, so latitude and longitude must be set.
  On macOS it needs `CoreLocationCLI`. Price times are taken as local time.
- `bikeshare-station-status`, `tesla-energy`: menus are flat, without submenus. Changed settings
  reach a menu bar item when its command is run again.
- AI tools are not included.
