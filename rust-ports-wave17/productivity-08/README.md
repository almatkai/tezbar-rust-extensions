# productivity-08

Six Raycast extensions as native Rust process extensions, one module per extension in `src/`.
`kit.rs` holds the screens and forms, `store.rs` the user's files, `tray.rs` the menu bar item,
`secrets.rs` the encrypted keys and `when.rs` the dates.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Delivery Tracker (`delivery-tracker`) | `track-deliveries`, `track-new-delivery`, `menu-bar`, `view-archived` | Optional: the user's own UPS and FedEx keys | With keys the dates come from the carrier, without them and for USPS the user sets them. A tracking number is sent only to its own carrier. |
| Ship24 Package Tracker (`ship24-client`) | `my-packages` | A Ship24 API key | Add, rename and remove packages; status, history and details. |
| Time Logs (`time-logs`) | `startTimer`, `stopTimer`, `viewLogs`, `viewProjects`, `exportLogs`, `menuBarTimer` | None | Timers, projects, monthly totals, daily summary, Markdown report. |
| Comodoro (`comodoro`) | `get`, `start`, `stop` | The `comodoro` program with its server running, a preset and a protocol | Speaks the command line of version 1 and later, and the older one. |
| YouTube Subscriber Count (`youtube-subscriber-count`) | `index` | A YouTube Data API key and a channel ID | The count in the menu bar, refreshed every minute, with a notice about new subscribers. |
| Hipster Ipsum (`hipster-ipsum`) | `paragraphs`, `sentences` | None | Copies or pastes text from hipsum.co. |

All six are for Windows and macOS.

**Notis was dropped.** The extension only sends messages to `POST https://api.notis.ai/submit`. Checked on
25 December 2026: the service is healthy, but this address answers 404 like any made-up one, while other
POST addresses answer. It is not among the 494 paths of the published API description either.

## How the user's data is treated

- Time logs, deliveries and packages are changed in one atomic step under a file lock, also when two
  processes write at once. A damaged file is never overwritten; the screen says where it is.
- A time log that was running while the clock was set back is kept with one interval and a request to
  correct it. Entries that cannot be read stay in the file.
- Deleting asks first. Deleting a project keeps its time logs.
- UPS and FedEx sign-in tokens stay in memory. Keys that the menu bar item needs are kept with Windows'
  encryption for the user, or in the login keychain on macOS, until the item is removed.
- Comodoro is started with a list of arguments, at most five seconds long, and is ended after that.

## Gaps

- The app does not run a command by the `interval` of its manifest. The menu bar items appear after their
  command was run once and then refresh themselves; "Remove This Item" ends them.
- YouTube: a system notice takes the place of Raycast's confetti.
- Time Logs: there is no menu bar item while no timer runs.
- Comodoro: the server is not started by the extension; the original does not do that either.
- Not tried with real accounts or programs: UPS, FedEx, Ship24 and YouTube with valid keys, a real
  Comodoro, and the macOS keychain. Test builds use a file in place of the keychain.

## Tests

`tests/test_protocol.py` runs every command. The web services are a local server and Comodoro is a script
in the folder of the test. Without keys, the real services were only asked whether they still exist.
