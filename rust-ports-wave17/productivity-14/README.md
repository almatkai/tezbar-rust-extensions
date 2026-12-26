# productivity-14

Eight Raycast extensions as native Rust process extensions, one module per extension in `src/`.
`kit.rs` holds the screens and forms, `net.rs` the requests, `tray.rs` the menu bar item and
`secrets.rs` the encrypted key that this item needs.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Universal Inbox (`universal-inbox`) | `index` | An API key and the address of the instance | Details of every kind of notification, delete, unsubscribe, snooze, make, plan, complete and link tasks. |
| Super Productivity (`super-productivity`) | `menu-bar`, `view-tasks`, `view-today`, `create-task`, `current-task`, `quick-add`, `view-scheduled`, `view-archived`, `view-tags`, `view-projects` | The program with its Local REST API turned on; a token only if the API asks for one | Quick add reads `Buy milk +Shopping #groceries @tomorrow 30m`. |
| Tny (`tny`) | `manage-links`, `shorten-selected-url-and-copy`, `shorten-selected-url-and-replace` | A personal access token of Chief Tools with the scope `tny:links:write` | Takes the clipboard when nothing is selected. |
| In the Timezone (`in-the-time-zone`) | `in-the-time-zone` | None | The timeline is one picture, redrawn every minute. |
| Fisher (`fisher`) | `list-installed-plugins`, `search-plugins`, `remove-plugin`, `update-plugins` | Fish and Fisher; a GitHub token is optional | **macOS only**: Fish has no native version for Windows. |
| Typora Note Creator (`typora-note-creator`) | `create-note` | A folder for the notes and an app | A note that exists is never changed, and nothing leaves the chosen folder. |
| Oblique Strategies (`oblique-strategies`) | `get-oblique-strategy`, `search-oblique-strategies`, `generate-new-oblique-strategy` | Tezbar AI for the last command | The package holds no card texts. They are read from the original's file at a fixed commit and kept on the computer. |
| Screenpipe (`screenpipe`) | `list-pipes` | Screenpipe running on this computer | Talks to `localhost:3030` only, asks only for the list of pipes and keeps nothing. |

No extension was dropped. Seven are for Windows and macOS.

## How the user's data is treated

- Whatever changes something on a server is sent once. Without a clear answer the message says that the
  change may have arrived and where to look.
- Deleting, archiving and unsubscribing ask first.
- Keys travel in a header to the host of their service, and redirects are not followed with them. They are
  replaced when a service repeats them in an error.
- The app gives no settings to background work. The Super Productivity token is therefore kept with
  Windows' encryption for the user, or in the login keychain on macOS, until the menu bar item is removed.
- Fisher runs five fixed commands. The name of a plugin reaches Fish as a variable, never as shell text.

## Differences from the originals

- Tny signs in with a personal token in place of OAuth, whose client belongs to the original's author.
- In the Timezone: the app keeps the left and right arrow keys for itself, so Cmd/Ctrl+B and F and
  Option/Alt+B and F move through the day. The city list (city-timezones 1.3.4, MIT) is loaded once from
  jsDelivr instead of being part of the package; until then the clocks work without sunrise and search.
  Sunrise and sunset follow the formulas of SunCalc (Vladimir Agafonkin, BSD-2-Clause).
- Universal Inbox also lists GitHub notifications that are neither a pull request nor a discussion. The
  original hides them.
- Typora Note Creator refuses titles that cannot be a folder name.

## Gaps

- The app does not run a command by the `interval` of its manifest. The menu bar item appears after its
  command was run once and then refreshes itself every 30 seconds; "Remove This Item" ends it.
- In the Timezone: extensions are not told whether the app is light or dark, so the timeline is always
  dark. The picture was checked as SVG text, not looked at in the app.
- Universal Inbox: only the first page of notifications is loaded, as in the original.
- Metadata panels show tags as plain text without their colours.
- Not tried with real accounts or programs: Universal Inbox, Tny, Super Productivity, Fish, Typora,
  Screenpipe, Tezbar AI and the macOS keychain. Test builds use a file in place of the keychain.

## Tests

`tests/test_protocol.py` runs every command. The web services are a local server, Fish is a script in the
folder of the test, and the cards in the tests are made up.
