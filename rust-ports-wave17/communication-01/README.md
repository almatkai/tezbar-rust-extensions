# communication-01

Seven Raycast extensions as native Rust process extensions. One module per extension in `src/`, with
the parts of the two large ones in `src/spark/` and `src/proton_mail/`. `kit.rs` holds what they share:
a stack of screens, forms, questions and rows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Element | `index`, `calculateMolarMass` | None | Symbols, names and weights are built in, so masses work without a network. The other facts come from the public Periodic-Table-JSON project and are kept for a month. |
| Instapaper | `save-clipboard` | Email address and password of the account | The "Simple API" of Instapaper. |
| SwitchHosts | `switchhosts` | "HTTP API" turned on in the SwitchHosts app | Talks to `127.0.0.1:50761`. Only SwitchHosts itself changes the hosts file. |
| Search Router | `search`, `browse-search-engines`, `add-custom-search-engine` | None | `!w cats` opens the search page directly. Downloads Kagi's public list of bangs; a few engines are built in for the time before that. |
| Smart Calendars AI | `create-calendar-event-from-url`, `create-calendar-event-from-text`, `create-calendar-event-from-image` | The Smart Calendars app | **macOS only**: the app exists only there. It gets the content through its `smartcalendars://` addresses. |
| Spark | `show-inbox`, `search-mail`, `find-verification-code`, `pick-verification-code`, `show-folders`, `show-agenda`, `find-free-time`, `search-contacts`, `compose-email`, `show-meetings` | Spark Desktop with its command line tool turned on | Everything goes through the `spark` program; Spark's own files are not read. |
| Proton Mail | `list-emails`, `compose-email` | Proton Mail Bridge, with the username and password it shows | IMAP and SMTP. New preference `fingerprint`, see below. |

All but Smart Calendars AI are for Windows and macOS.

## Dropped

Checked in December 2026:

- **Superhuman**: its only command is an empty placeholder. The rest are tools for Raycast AI.
- **Omnivore**: the service has ended. `api-prod.omnivore.app/api/graphql` answers with HTTP 404 and
  the website is an archive that offers the domain for sale.
- **Capture**: the service has ended. `www.capture.so` says that Capture is no longer available,
  `api.capture.so` has no deployment and `capture-producer-prod.herokuapp.com/capture` answers with
  HTTP 404.

## The connection to Proton Mail Bridge

Bridge makes its own certificate, which nobody vouches for. On this computer it is accepted. A Bridge on
another computer has to show the certificate whose SHA-256 fingerprint is in the setting `fingerprint`;
without it the extension shows the fingerprint it saw and sends no password. Without encryption the
password is sent only within this computer.

The decrypted text of e-mails stays in memory. "Open Original in Browser" writes a file that is removed after a
minute; scripts in it cannot run.

## Questions before an action

Sending an e-mail, moving one to the trash or blocking a sender in Spark, deleting one permanently in
Proton Mail, answering an invitation, creating an event with guests and deleting an own search engine
ask first. Not asked, because it can be undone: marking, archiving, snoozing, moving, the trash of
Proton Mail, and switching a hosts entry.

If the connection ends just after an e-mail was handed to Bridge, the extension says that it may have
been sent and keeps the text, so nobody sends it twice without knowing.

## Tests

`tests/test_protocol.py` runs every command against a local web server, a stand-in for the `spark`
program and a stand-in for Bridge (`tests/bridge.py`: IMAP and SMTP with real TLS and a key made for
these tests). No real account, mailbox, calendar or hosts file was used and nothing was sent. The two
tests of Smart Calendars AI run on the Mac only.

All tests pass on Windows and on the Mac (`tools/remote.py`, December 2026).

## Gaps

- **Not tried with the real programs or accounts**: Spark, Proton Mail Bridge, Instapaper, SwitchHosts and
  Smart Calendars were tested only with prepared answers.
- **Spark**: no photos of contacts and no suggestions while typing a recipient. Dates and tags are text
  fields. All-day events cannot be created (also not in the original).
- **Proton Mail**: no quicklink to the current view and no action that starts Bridge. The preview next to
  the list loads for the whole list within eight seconds, not for the selected row only. Going from the inbox to
  the mailboxes is an action, "Show Mailboxes", not the Escape key. Files are not sent along when forwarding (also
  not in the original); the form says so. Addresses with letters outside ASCII cannot be written to.
- **Proton Mail**: HTML that is nested extremely deeply is shown as plain text, because reading it as HTML could
  take minutes.
