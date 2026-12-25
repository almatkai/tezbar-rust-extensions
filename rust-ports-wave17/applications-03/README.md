# Applications 03

Rust ports of three large extensions: Anytype, Bluesky and Telegram. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `anytype` | `create-object`, `browse-spaces`, `search-anytype`, `add-to-list`, `create-type` | The Anytype app, open on this computer. It is paired once with a four-digit code, or an API key is entered in the settings | Uses the app's local API, version 2025-11-08. Channels, objects, types, properties, tags, members, collections with their views, templates and pins. Creates, edits and deletes. |
| `bluesky` | `menu-bar-notifications`, `home`, `timeline`, `search`, `new-post`, `notifications`, `recent-posts` | Handle and app password | Posts, replies, quotes, likes, reposts, follows, mutes and blocks. `menu-bar-notifications` is a menu bar item, renewed every five minutes. |
| `telegram` | `authenticate`, `browse-chats`, `send-message`, `view-saved-messages`, `send-saved-message` | API ID and hash of an own app from my.telegram.org, then a QR code scanned with the phone | The user's own account over MTProto. Reads and searches messages, previews pictures, downloads attachments, sends text and files. Two-step verification is supported. |

## Behaviour worth knowing

- Publishing a post, reposting, blocking, sending to a chat, deleting, removing from a collection and
  signing out ask first. "Cancel" is the default answer. Likes, follows and mutes can be taken back and do
  not ask. Saved Messages are seen only by the user, so saving there does not ask.
- A change is sent once. Telegram messages carry a number that lets the server drop a second copy, so
  after a lost connection the same message is offered again without being doubled.
- Editing an Anytype object sends only the fields that were changed.
- Reading a Telegram chat never marks it as read.
- Received pictures, videos, sounds, PDF and plain text files open directly. Any other file is only shown in
  its folder. Downloads are kept in the temporary folder of the extension.

## Telegram's protocol

The `grammers` crates 0.12.0 do encryption, framing and data types. They are pure Rust, licensed MIT OR
Apache-2.0, and had their last release in November 2026. Only the lower crates are used (`-crypto`,
`-mtsender`, `-session`, `-tl-types`), without the client crate and without SQLite.

## Secrets

- The Bluesky session, the Anytype key made by pairing and the Telegram access keys are encrypted for the
  current user on Windows (DPAPI) and kept in the login keychain on macOS. Passwords are not saved by the
  extensions.
- The password for Telegram's two-step verification never leaves the computer; only a proof is sent.
- Tests check that no password, token or key is in a view, a host call or a readable file.

## Gaps

- Tested against the local fixture server, never with a real account or the real Anytype app.
- `telegram`: the encrypted connection ran for real on 2026-12-25 on macOS, against Telegram's public test server
  and without an account: a new access key was made, a ping was answered, and the saved key opened a second
  connection. The server refuses any other request without a registered API ID, so the refusal is all that came
  through the whole client. An API ID that is accepted, the sign-in with the QR code and the second password,
  chats, sending and files are tested over HTTP with the fixture server only. Try them with a real account.
  Repeat the check: `cargo test --lib the_real_connection_works -- --ignored --nocapture` (40 seconds, needs
  the internet, no account).
- `telegram`: when Telegram cannot be reached at all, the message appears after up to 40 seconds (two tries
  of 20). A closed port is reported at once.
- `telegram`: the 100 latest chats are listed. No topics of forums, no replies, reactions or scheduled
  messages. Uploads end at 2 GB and downloads at 500 MB, and each must finish within four and a half minutes.
- `telegram`: `openRouterApiKey` belongs to the AI tools of the original and has no effect.
- `anytype`: file properties are shown but cannot be edited. Member requests are shown but cannot be answered. Type
  icons appear as the nearest icon Tezbar can draw. Objects are offered in forms from the 100 changed last.
- `anytype`: links open in the app registered for `anytype://`. The app chosen in the settings is used by
  "Open Anytype" only.
- `anytype`: no Quicklinks from the form for new objects.
- `bluesky`: posts are text only, without pictures. Videos are shown as their preview picture.
- On macOS the tests ran in a sandbox with a stand-in for the keychain.
- AI tools are not included.
