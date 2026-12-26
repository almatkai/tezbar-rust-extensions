# communication-02

Eight Raycast extensions as native Rust process extensions. One module per extension in `src/`, with the
parts of the larger ones in folders of the same name. Shared: `kit.rs` (a stack of screens, forms,
questions, rows), `body.rs` (foreign mails as harmless Markdown), `slack.rs`, `secrets.rs`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Resend | `api_keys`, `domains`, `emails`, `received-emails`, `inboxes`, `contacts`, `careers` | An own API key with "Full access" | Everything goes through `api.resend.com`. |
| Himalaya | `sync`, `envelopes`, `reset` | The `himalaya` program with a configured account | `sync` saves the envelopes of all folders; `envelopes` shows them. Understands versions 1 and 2 of the program. |
| v0 by Vercel | `view-chats`, `new-chat`, `create-project`, `view-projects`, `view-billing`, `manage-profiles` | A v0 API key | Keys of further profiles are encrypted for the user (Windows: DPAPI, macOS: keychain). |
| Slack Templated Message | `create-template`, `send-message`, `export-templates`, `import-templates` | A token of an own Slack app | New preference `slackToken`, see below. |
| Slack Summarizer | `summarize-channel`, `summarize-thread` | A token of an own Slack app, an OpenAI API key | New preference `slackToken`, see below. |
| BBC News Headlines | `bbc-news` | None | The public RSS feed. |
| Horoscope | `daily-horoscope`, `weekly-horoscope`, `monthly-horoscope` | A default sign | `freehoroscopeapi.com`, as in the original. |
| Deutscher Wetterdienst | `rainradar` | None | The film is taken apart, because the app shows only the first picture of a GIF. |

All eight are for Windows and macOS. None was dropped: in December 2026 every service still answered.

## Slack

The originals sign in with the Slack app of their author. Here the user creates an own app: without a
token both extensions show "Create Slack App", which opens Slack with the name and the needed rights
filled in. The User OAuth Token of that app goes into the extension settings.

## Sending only once

Every change is sent once; only reads are repeated after a rate limit or a server error. Each drawing
gives the actions new ids, so a second press of the same key does nothing.

- **Resend, mails and replies**: ask first, and carry an `Idempotency-Key`. After a time without an answer the
  same mail keeps its key, so that Resend does not send it twice. A changed mail gets a new key, and the
  extension asks whether to send again.
- **Slack messages**: ask first. An attempt without an answer is remembered, also after a restart, and the next
  question says that the message may already be there.
- **v0 chats, messages and projects, Resend keys, domains and applications**: after an attempt without an answer
  the next press asks "Send Again?".

Deleting anything asks first, also canceling a scheduled mail, moving a thread to the trash, making a share
link, showing a v0 chat to others and uploading files to v0. A new Resend token is never shown; it
goes to the clipboard after a question.

## Tests

`tests/test_protocol.py` runs every command against a local web server. Himalaya is played by Python scripts
that record how they were started. No real account, mailbox, workspace or key was used, and nothing was
sent. Run with `tools/remote.py communication-02`.

## Gaps

- **Not tried with real accounts or programs**: Resend, v0, Slack, OpenAI and Himalaya were tested only with
  prepared answers. For version 2 of Himalaya only the reading of its answers has tests, not how it is started.
- **Himalaya**: the manifest asks for a sync every five minutes, but no part of Tezbar was found that starts commands
  on a schedule. Use the Sync command or "Sync Now" in the list. A moved mail appears in its new folder
  after the next sync, because it has a new id there. On Windows the program must be an `.exe`.
- **Resend**: the sign-in of the original belongs to its author's app and is replaced by an API key.
  Attachments from files and from a web address are both in the form instead of a choice between them.
- **v0**: the list of models was brought up to date (`v0-pro`, `v0-mini`, `v0-max`, `v0-max-fast`). Environment
  variables are one text field; there are no actions to add or remove single ones. After a failed attempt they have
  to be entered again, because they are not kept. A folder is uploaded with hidden files such as `.env`; the question
  before it names twelve files, the hidden ones first, and counts the others.
- **Slack Summarizer**: OpenAI ends the models the original names, so every name that starts with `gpt-4` or
  `gpt-3.5` is replaced by `gpt-6-luna`. `gpt-5`, `gpt-5-mini` and `gpt-5-nano`, switched off in December 2026,
  are replaced by `gpt-6.2-sol`, `gpt-6.1-terra` and `gpt-6-luna`. Reads at most 10,000 messages of a channel.
- **Rain radar**: shows about one picture a second. Whether the change of pictures flickers in the app was not
  looked at.
- The tools for Raycast AI and the widgets of the originals are not part of the port.
