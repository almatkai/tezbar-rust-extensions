# Applications 04

Rust ports of 6 extensions for a music player, a TV server, lights, focus, Minecraft and colors.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `cider` | `now-playing`, `next-track`, `previous-track`, `adjust-volume`, `toggle-autoplay`, `add-to-library`, `favorite-track`, `play-pause`, `seek`, `stop-playback`, `show-queue`, `synced-lyrics` | Cider with its web interface turned on, and its token in the settings if it asks for one | Asks Cider again every second, for lyrics every half second. |
| `sonarr` | `index`, `search-series`, `series-library`, `download-queue`, `history`, `blocklist`, `missing-episodes`, `unmonitored-series`, `instance-status` | Address and API key of one or two Sonarr servers | A series is always added to the server that found it. |
| `govee` | `control-govee-lights`, `govee-menu-bar` | "LAN Control" turned on in the Govee Home app, or an own Govee API key | Uses the network first and the cloud for the rest. |
| `hyper-focus` | `index` | The Hyper Focus service | macOS only: the service exists only there. |
| `prism-launcher` | `index`, `join-server`, `favorite-servers`, `minecraft-screenshots` | Prism Launcher | Instances are only read, never changed. |
| `nippon-colors` | `index` | None | The list is the data file of the original, read from its public repository and kept for 90 days. |

Dropped from this lane:

- `raycast-monkeytype-theme` only makes themes for Raycast.
- `headlines` has one source, `api.lil.software/news`, and that answered HTTP 503 every time it was asked.

## Changes and questions

- `sonarr` asks before a download is removed and before monitoring is changed. The question about a
  download says that the files downloaded so far are deleted too. The original cannot delete a series
  or its files, so this port cannot either.
- Clearing the queue of Cider, deleting a Govee scenario and moving a screenshot to the trash ask first.
  "Cancel" is the default answer.
- A change is sent once and never repeated.

## Limit of the Govee cloud

It takes ten commands per light and minute. They are counted in the extension, also across restarts, and
the eleventh is not sent. If Govee refuses a command itself, nothing is sent to that light before the time
it names. Coloring segments takes one command per color, at most nine, so one is left to switch the light
off. When the limit is reached, coloring waits and says so.

## Secrets

- The keys stay in the settings of Tezbar. Only the menu bar item of Govee needs a copy, because Tezbar
  gives no settings to background work. It is encrypted for the current user on Windows (DPAPI) and kept in
  the login keychain on macOS. "Remove This Item" deletes it.

## Programs that stay open

On Windows, Prism Launcher is started through Explorer (`src/detached.rs`), because Tezbar ends the
processes of an extension with its command and the launcher is a window the user goes on using. Nothing
hidden keeps running. On macOS `open` starts it.

## Gaps

- `govee`: no quicklinks, because Tezbar has no links that open a command. Color tags are saved with "Save",
  not by going back. The sensitivity of the microphone is a list of actions and not a submenu. Scenarios
  offer only icons that Tezbar can draw. Coloring segments through the cloud ends with the command.
- `govee-menu-bar`: changed settings reach the item when its command is run again. It asks the lights every
  ten minutes and after every change made in Tezbar.
- `cider`: the current line of the lyrics is marked but not selected. The original used a live
  connection; this port asks repeatedly.
- `prism-launcher`: a page of screenshots holds about 1.3 MB of previews. Later ones show an icon.
- `sonarr`: posters are shown only from public `https` addresses, because one on the server would need the key.
- Unit and protocol tests passed on macOS (in a sandbox) and on Windows, against local stand-ins for the
  services, a light on the network, a Minecraft server and macOS programs. Test builds do not start Prism
  Launcher on Windows, use the real Recycle Bin or keychain, or look up the addresses of Minecraft servers.
- Nothing was tried inside Tezbar itself, with real lights, or with a running Cider, Sonarr, Hyper Focus or
  Prism Launcher.
