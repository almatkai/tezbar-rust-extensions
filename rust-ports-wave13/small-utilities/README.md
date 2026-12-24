# small-utilities

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| random-password-generator | `index` | None | Ten kinds of password in eight lengths. Every enabled character class appears at least once, and all such passwords are equally likely. Only the chosen length is saved. |
| beat-per-minute | `calculate-bpm` | None | Average tempo since the first beat. A beat after the time set in `seconds` starts a new measurement. |
| dice-and-coin | `toss-coin`, `throw-dice`, `throw-custom-dice` | None; `min` and `max` for the custom die | Results are drawn as text symbols. A bad range shows what to fix, with Open Settings. |
| lorem-picsum | `index`, `list` | None | Sizes from 1 to 5000, the service's limit. The list loads 100 photos at a time, up to 2000. |
| days-until-christmas | `index`, `menu-bar` | None | The tray entry updates itself, returns after a restart, and gives back its background lease through Remove Countdown. |

Random results come from the operating system's secure source (`getrandom`), without modulo bias.
Time left is counted on the local wall clock, so daylight saving adds no stray hour.

## Gaps

- **Password in the clipboard history:** the extension API has no private clipboard write, so a
  copied password can be recorded by clipboard history like any other text.
- **Password strength** is computed from the number of possible passwords. The Store version runs
  zxcvbn, which also reports dictionary words and patterns.
- **Launcher subtitles:** the host has no call to change a command's subtitle and does not run
  `interval` commands. `days-until-christmas` `index` therefore shows the time left when it is run,
  and `throw-custom-dice` names its range in the result.
- **Windows tray:** Windows shows no text beside a tray icon. The countdown is in the tooltip and
  the menu.
- **macOS:** the code has no Windows-only parts, but it was not built or run on macOS.
- **Real app:** tests use the protocol harness and a real import. The screens and the tray icon
  were not checked by eye in the running app.
