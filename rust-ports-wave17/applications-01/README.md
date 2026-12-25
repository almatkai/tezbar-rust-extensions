# applications-01

Thirteen Raycast extensions as native Rust process extensions. One module per extension in `src/`;
`kit.rs` (screens, forms, rows, requests), `secrets.rs` (encrypted values), `tokens.rs` and `oauth.rs`
(sign-in) come from the accepted lane `rust-ports-wave16/accounts`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Microsoft Teams | `findChat`, `findUser`, `setPresence`, `setStatus` | Client ID and tenant ID of an own app registration, then a browser sign-in | Microsoft Graph. The registration needs the platform "Mobile and desktop applications", the redirect address that the extension shows, and public client flows. The address of the last page is pasted into the extension. |
| Microsoft Teams Calling | `controlMeeting`, `toggleMute`, `toggleVideo`, `leaveCall` | Third-party API turned on in the privacy settings of the Teams desktop app | Talks to `127.0.0.1:8124`. Teams asks once for permission. |
| Microsoft Azure | `console` | None | Own table of services; links to the Azure Portal. |
| Terminal Shop | `terminaldotshop` | Access token from `ssh terminal.shop -t tokens`; products are shown without it | New preference `accessToken`. Card numbers are entered on the page of the shop only. |
| Slack Status | `setStatus` | User token `xoxp-…` of an own Slack app; the extension copies the app manifest | Presets, durations, paused notifications, several workspaces, a status written by the AI of Tezbar and shown before it is sent. |
| Transmission | `listTorrents`, `addNewTorrent`, `openTransmissionWebInterface` | Host, port, username, password | Remote access must be on in Transmission. |
| Grok Build (slug `cursor`) | `index` | None | Reads the index `docs.grok.com/llms.txt`. |
| Jira Search | `issue`, `board`, `filter`, `project`, `image` | Domain, email address, API token | `@project #type ~assignee` in the issue search. `image` deletes saved icons. |
| Twitter Video Downloader | `index`, `download-from-clipboard` | None | `api.vxtwitter.com` names the files, they come from X. Existing files are never replaced. |
| Twitter Trendscast | `twitter-trendscast` | None | Four searches on X. |
| Clear Clipboard | `index` | None | |
| Dashlane | `open-dashlane` | None | Opens the web app. |
| Typographer | `index` | None | Works without a network on the text selected in another app. |

All thirteen are for Windows and macOS.

**Pocket was dropped**: Mozilla ended the service. `getpocket.com` shows only a farewell page and
its API address `getpocket.com/v3/get` answers with HTTP 502 (checked in December 2026).

## Questions before an action

Placing an order, subscribing, emptying the cart, deleting an address or card, removing torrents,
pausing or resuming all torrents, and deleting a preset or workspace ask first. Not asked, because the
command or form is itself the request: setting a status or presence, the controls of a meeting, and
pausing one torrent. An order carries a key that stays the same when the user tries again after an
unclear answer, so the shop can recognise the repetition.

## Tests

`tests/test_protocol.py` runs every command against a local web server and, for meetings, a local
WebSocket server. No real account, shop, meeting or Transmission was used. These tests save a private
value and need the encryption of the system: `test_encrypted_*` and the unit test
`secrets::tests::saved_text_is_encrypted_and_comes_back`.

All tests pass on Windows and on the Mac (`tools/remote.py`, December 2026).

## Gaps

- **macOS keychain**: the code that saves private values there was compiled, not run. Tests on the Mac use a
  stand-in, because they may not touch the keychain.
- **Not tried with real accounts**: everything that needs a token, an app registration, a meeting or a
  Transmission server was tested only with prepared answers.
- **Microsoft Teams**: the sign-in ends on `raycast.com`, the redirect address existing registrations
  have. That page sees the one-time code, which is useless without the proof kept on this computer.
- **Microsoft Teams Calling**: `controlMeeting` is a list, not a grid of buttons.
- **Slack Status**: no sign-in through the Slack app of Raycast, and no links that set a status from
  outside. The emoji is typed as a code or character, there is no picker.
- **Terminal Shop**: the browser sign-in belongs to Raycast's app, so a token is entered instead. The
  region is always North America; the shop listed no products for Europe.
- **Transmission**: a server with a self-signed certificate is refused. Files and pieces are shown for
  the first 40 torrents of the list, and the list ends after 300.
- **Jira Search**: at most 100 issues and 50 boards, filters or projects per search.
- **Grok Build**: it was not checked that the documentation site runs a search from the `?q=` address.
- **Twitter Video Downloader**: no progress while a file loads; it stops after about four and a half minutes.
- **Clear Clipboard**: the clipboard history of Tezbar keeps its entries.
- **Typographer**: own rules for the usual cases, not every rule of the library Typograf.
