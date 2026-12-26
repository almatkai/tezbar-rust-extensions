# productivity-16

Thirteen Raycast extensions as native Rust process extensions, one module per extension in `src/`.
`kit.rs` holds the screens and forms (from productivity-14), `net.rs` the requests, `tray.rs` the menu bar
item, `secrets.rs` the encrypted keys, `smtp.rs` the mail conversation and `dates.rs` the days in typed text.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Penflow AI (`penflow-ai`) | `index` | Tezbar AI | Words, translations and three wordings for English and Chinese text. The prompts are our own. |
| Pangu for Raycast (`pangu-for-raycast`) | `pangu` | None | The rules and the test cases of pangu.js 4.0.7; its licence is in the package. Takes the clipboard when nothing is selected. |
| TaskNotes (`tasknotes`) | `quick-add-task`, `switch-default-vault`, `search-tasks`, `show-agenda`, `create-task` | The folder of an Obsidian vault | Uses the settings of the TaskNotes plugin in the vault. Quick add reads `Call Alex by friday #work @calls high priority`. |
| Translate.ge (`raycast-translate-ge`) | `index` | None | Georgian letters are translated to English, everything else to Georgian. |
| Incident.io (`incident-io`) | `incident`, `oncall`, `live-incidents`, `ai-incident-search` | An API key; Tezbar AI for the last command | The AI only turns the description into keywords. Without it the words of the search are used, and the list says so. |
| Heptabase (`heptabase`) | `append-to-journal`, `create-heptabase-card`, `search-heptabase`, `get-journal-range`, `search-whiteboards`, `review-journals` | A sign-in in the browser; the space ID only for links to the web app | Uses the MCP server of Heptabase. |
| Readeck (`readeck`) | `search`, `add` | The address of the server and an API token | Plain http is used only if the address was entered that way. |
| Chronometer (`chronometer`) | `index`, `start-chrono`, `stop-chrono`, `lap-chrono` | None | A start time in a file. Nothing runs while it counts. |
| Arabic Keyboard (`arabic-keyboard`) | `index` | None | Letters go to the end of the search field, which can be copied. |
| Beeminder (`beeminder`) | `beeminder` | The personal auth token and the username | Pinned goals come first. |
| Bibmanager (`bibmanager`) | `index` | The Python that has bibmanager | See below for the database. |
| Go Links (`go-links`) | `go` | A tailnet with golink as `go` | Plain http for `http://go` only. |
| Mail to Self (`mail-to-self`) | `send-mail` | A mail server, a sender and recipients | Always encrypted. |

All thirteen are for Windows and macOS.

**Dropped: rabbit hole (`rabbit-hole`).** The website whose journal it read is gone (checked on
25 December 2026): `/journal` and `/login` answer 404, the start page is the shop, and the journal call answers
the same 503 as a call with an invented name. The journal has moved into rabbit's own device software, so
there is no page left from which a user could copy a token.

## How the user's data is treated

- Whatever changes something on a server, and every mail, is sent once. Without a clear answer the message
  says that it may have arrived and where to look.
- Beeminder: goal, value and comment are shown before a datapoint is sent. Every form has a request id, by
  which Beeminder recognises the same datapoint if the user sends it again.
- **Beeminder takes the token only as a parameter.** It stands in the address when goals are read and in the
  body when a datapoint is sent. The address is never shown or written down.
- Other keys travel in a header to the host of their service, and redirects are not followed with them. They
  are replaced when a service repeats them in an error.
- Heptabase registers Tezbar itself as a client for every sign-in. The browser returns to an address on this
  computer (PKCE, `state`). The tokens are kept with Windows' encryption for the user, or in the login
  keychain on macOS, and go only to `heptabase.com`. Signing out also gives the access back there.
- The key of the incident.io menu bar item is kept in the same way until the item is removed, because the app
  gives no settings to background work.
- Mail to Self sends only over TLS, from the start or with STARTTLS, and checks the certificate. The password
  goes nowhere without it. Line breaks in the subject become spaces, and addresses with them are refused.
- TaskNotes writes a new file and renames it, never outside the vault. A change of status touches only the
  properties for status, change and completion; if a note is written in a way that does not allow that, it stays
  as it is. A deleted task goes to the trash after a question.
- Bibmanager's database is a Python pickle, which can run code. The port never opens it: the user's own Python
  and bibmanager read it with one of two fixed scripts and answer in JSON. The key of a paper is an argument.

## Differences from the originals

- Mail to Self: "None" as encryption and the setting for self-signed certificates are left out, and it asks before
  it sends.
- Beeminder also asks before it sends.
- Bibmanager: every typed word has to appear as it is. The original also accepts slightly misspelled ones.
- Readeck shows one sign for all bookmarks. The original gets the icon of every page from Google, which would
  tell Google the bookmarked sites.
- Date fields are typed: `2027-01-31`, `tomorrow` or `friday`.
- The commands have our own short descriptions.

## Gaps

- TaskNotes: the tool for Raycast's AI chat is left out; Tezbar has no such tools for extensions. Days in typed
  text are understood in English only.
- Tezbar chooses the AI model, and an answer arrives in one piece.
- The app does not run a command by the `interval` of its manifest. The incident.io menu bar item appears after
  its command was run once and then refreshes itself every minute; "Remove This Item" ends it.
- Chronometer: the open list is drawn twice a second, not ten times.
- Not tried with real accounts or programs: incident.io, Heptabase after the sign-in, Readeck, Beeminder with a
  token, a mail server on the internet, golink, bibmanager, Obsidian, Tezbar AI and the macOS keychain. Test
  builds use a file in place of the keychain and a folder in place of the trash.

## Tests

`tests/test_protocol.py` runs every command. The web services are a local server, which also plays Heptabase's
sign-in; the mail server speaks real TLS with a certificate made for tests; bibmanager is a stand-in for the
real package, run by the real Python; the vaults are folders of the test.
