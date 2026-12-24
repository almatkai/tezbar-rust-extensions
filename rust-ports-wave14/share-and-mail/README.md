# share-and-mail

Ten native Rust ports: file and text sharing, email aliases and mail services.
`src/kit.rs` holds what they share (screens, API answers, questions, rows), `src/files.rs` the
checks for files that are uploaded.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| 0x0 | Upload File, Upload History | None, or the address of your own server | The token that can delete a file stays in the private store and is never shown. A file without a token can only be removed from the list. |
| paste.rs | Create Paste, from Clipboard, Selected Text, Recent Pastes | None | Asks with a preview before publishing. Keeps the last 50 pastes. |
| Pastefy | Paste to Pastefy, Show Pastefy List | API key only for private pastes, folders and the list | Encrypts on this computer in the format of the website. A generated key is part of the link; a password of your own is not. |
| One-Time Secret | Send, Send from Clipboard, Recent Secrets | Username and API token only for Recent Secrets | The secret and the passphrase are never shown or stored. |
| Litterbox | Upload, Upload Selected Files, Recent Uploads | None | All files are checked before the first is sent. All files of one upload together have about 5 minutes. |
| SimpleLogin | Random Alias, Custom Alias, My Aliases | API key | |
| Addy | Create, Generate, My Aliases, Send from an Alias, Create with AI | API key; own server optional | Lists up to 2000 aliases. The AI command uses the AI provider set in Tezbar. |
| Purelymail | 11 commands for domains, users, rules, app passwords and credit | API token | A new app password is copied and never shown. Changing a user sends only the options you change. |
| Inbound | Domains and Addresses, Endpoints, Send Email | API key | |
| MailerSend | API Quota, Domains, Templates, Tokens, Users | API token | Activity covers the last 24 hours. The signing secret of webhooks is dropped. |

Deleting, publishing, uploading, sending, pausing and deactivating ask first.

## What was checked

All commands run against a local test server with synthetic clipboard, selection, AI and dialogs.
Nothing was uploaded or sent to a real service, and no account was used. Public requests without a
key showed that paste.rs, Pastefy and One-Time Secret answer, and that SimpleLogin, Addy, Inbound
and MailerSend ask for a key. Two services could not be confirmed from this computer:

- 0x0.st answered its start page with HTTP 500 (two attempts).
- litterbox.catbox.moe answered HTTP 403, and catbox.moe timed out.

Purelymail only accepts POST requests, so its API was not asked at all without a key.

## Gaps

- Pastefy: "Create Snippet from Paste" is missing, because extensions cannot create snippets in Tezbar.
- Addy: a new alias is described as "Created with Tezbar". The name of the program or website in front is not available to extensions.
- Purelymail: the credit does not appear as the subtitle of its command and is not updated every hour. The command shows it when you run it.
- The Raycast AI tools are not ported.
