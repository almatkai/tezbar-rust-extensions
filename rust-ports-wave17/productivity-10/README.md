# productivity-10

Five Raycast extensions as native Rust process extensions. One module per extension in `src/`, with the
parts of the larger ones in `src/tuya_smart/` and `src/ticktick_plus/` and the reader of the Roblox log in
`roblox_log.rs`. Shared: `kit.rs` (a stack of screens, forms, questions, rows), `secrets.rs` and `tray.rs`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Tuya Smart | `index`, `menubar`, `control-device` | Access ID, Access Secret and region of an own Tuya cloud project | Every request is signed. The cloud comes first; the local network (protocols 3.1, 3.3, 3.4 and 3.5) is used when the plan of the cloud project refuses or the device is offline there. |
| TickTick Plus | `today`, `inbox`, `next7days`, `overdue`, `completed`, `search`, `tags`, `filters`, `eisenhower`, `projects`, `manage-projects`, `quick-add`, `habits`, `pomodoro`, `profile`, `menu-bar`, `background-check`, `logout` | An own API token: TickTick on the web, Settings, Account, API Token | New preference `apiToken`, see below. |
| Roblox | `search-users`, `show-user`, `get-my-account`, `search-games`, `show-game`, `favourite-games`, `playing-game`, `favourite-game-players`, `show-image` | None | Public addresses only, no sign-in. `playing-game` reads the log files of the Roblox player. |
| Control D | `list-profiles`, `modify-profile`, `change-filters`, `learn-my-ip`, `status` | An API key with write access | Deleting a profile, folder or rule asks first. |
| ntfy | `ntfy` | A topic, as an argument or as the default | The access token goes only to the server in the settings; redirects are refused. |

All five are for Windows and macOS. None was dropped.

## Sending only once

A change is sent once and never repeated, also not after a time without an answer; only reads can be
repeated. Each drawing gives the actions new ids, so a second press of the same key does nothing.

- **Tuya**: after a command the state is read again, and that answer is shown.
- **ntfy**: a message goes out only when the command is run. A topic on `ntfy.sh` can be read by everyone who
  knows its name.
- **TickTick, Control D**: deleting asks first.

## TickTick sign-in

The original signs in with the TickTick app of its author. Here the user makes a personal API token in
TickTick and puts it into the extension settings. `logout` forgets what the extension has saved; the token
itself is removed in the settings.

## Tests

`tests/test_protocol.py` runs every command against a local web server. It plays the Tuya cloud, which checks
the signature of every request, and TickTick, which keeps its tasks. The signatures and the encryption of the
local Tuya protocol also have unit tests against known values. No real account, device or topic was used,
and nothing was sent. Run with `tools/remote.py productivity-10`.

## Gaps

- **Not tried with real accounts or devices**: Tuya, TickTick, Control D and ntfy with a token were tested only
  with prepared answers, the local Tuya protocol only with its messages.
- **Commands on a schedule**: no part of Tezbar was found that runs the `interval` of a manifest. The menu bar
  items refresh themselves instead (Tuya every 10 minutes, TickTick every minute). The background check of
  TickTick runs every 15 minutes, only while its menu bar item is on. Its alerts appear in the next TickTick
  view that is opened.
- **TickTick, not documented by the service**: smart lists (`filters`), the account name and the statistics are
  shown only if TickTick hands them out to the token. Otherwise the view says so. Archiving a project sends a field that TickTick documents only for reading, and checks the result.
- **TickTick, smaller than the original**: a running Pomodoro is not synchronized live, only a finished session
  is recorded. A due date can be changed but not removed. Undo is an action instead of a button in the toast.
  The streak of a habit covers seven days.
- **Tuya**: devices that answer a local question with "json obj data unvalid" are not supported locally.
- **Roblox**: up to three pictures of a game are shown below each other instead of changing. "Open in Browser" of
  `show-image` keeps the address of the original, `api.toilettowerdefense.com`, which answered 503 in December
  2026. Pictures over 1.4 MB are not shown. For a data center that is not in the list, the address of the game
  server is looked up at `ip-api.com`, as in the original, without encryption.
- **Control D**: `api-v6.controld.com` and `verify.controld.com` could not be reached from the computer used for
  writing this. `status` and `learn-my-ip` say so when that happens.
- The tools for Raycast AI are not part of the port.
