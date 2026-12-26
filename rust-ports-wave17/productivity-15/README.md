# productivity-15

Eight Raycast extensions as native Rust process extensions, one module per extension in `src/`.
`kit.rs` holds the screens and forms, `net.rs` the requests, `tray.rs` the menu bar item, `secrets.rs`
the encrypted keys, `tab.rs` the address of the front browser tab and `html.rs` the way from HTML to
Markdown.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Prisma CLI Commands (`prisma-cli-commands`) | `index` | None | 42 commands with their options, copied as they are or with npx, yarn or pnpm. |
| Kimai (`kimai`) | `log-time`, `logged-hours`, `stop-timer`, `timesheets` | The address of your Kimai and an API token, or email and API password | Plain HTTP only if the setting says so. |
| PromptNote (`promptnote`) | `search-notes`, `create-note`, `quick-capture`, `browse-tags`, `favorites`, `archive` | Login with email and password inside the extension | Notes with versions, tags, favorites, votes and PIN protection. |
| esa Search (`esa-search`) | `searchPost`, `createPost` | Team name and access token, a second team if you like | |
| Mound (`mound-for-pile`) | `index` | The app Pile | Reads and adds posts and journals. |
| Voicenotes (`voicenotes`) | `search-notes` | The token from Settings > Integrations > Obsidian | |
| Share a Quote (`share-a-quote`) | `copy-selected-text-as-quote-with-link` | macOS asks once whether Tezbar may read the browser | |
| Advice Slip (`advice-slip`) | `get-advice` | None | |

All eight are for Windows and macOS.

## Dropped

- **M3O** (`m3o`): its own manifest says that it is deprecated and that its commands no longer work. Both
  commands only show that message. `api.m3o.com` does not answer, and m3o.com belongs to another product.
- **SendAI** (`send-ai`): it signs in only through Google with an OAuth client id of the author, which
  `auth.sendai.fun` exchanges for a wallet session. There is no setting for a key, the documentation of
  SendAI describes none, and `api.sendai.fun` answers 404 at its root and at `/docs`.

## How the user's data is treated

- Whatever changes something on a server is sent once. Without a clear answer the message says that the
  change may have arrived. New notes and versions of PromptNote get their id on this computer, so saving
  once more finishes the first attempt and never makes a second one.
- Stopping a timer and deleting ask first.
- Keys travel in a header to the host of their service. Redirects are not followed, and a key that a
  service repeats in an error is replaced.
- **Mound** never writes to a post that exists. A new post is a new file. `index.json` and `piles.json`
  get one more entry as text, so every other byte stays as Pile wrote it, and they are replaced in one
  step only if nobody changed them meanwhile. Paths that lead out of the journal are neither read nor
  written, and a folder that holds a journal already is refused.
- **PromptNote** gets the password once and it is not kept. The login is kept with Windows' encryption for
  the user, or in the login keychain on macOS. So is the key made from the PIN, for 15 minutes; the PIN
  itself is not kept. The original keeps the PIN as readable text.
- **Kimai**: the app gives no settings to background work, so the credentials are kept encrypted in the
  same way until the menu bar item is removed.

## Worth a decision

PromptNote keeps its notes in a Supabase project. `src/promptnote/account.rs` holds the public ("anon")
key of that project. It is not a secret and not an OAuth client: the web app of PromptNote hands the same
key to every browser, and it gives no access without the login of the user. Nobody can use the service
without it. PromptNote has not published this interface for other programs.

## Differences from the originals

- Kimai loads every page of projects, activities and entries; the original stops at 50. Stopping a timer
  asks first. The edit form shows and keeps the times of the Kimai account's own time zone, and a time
  that is not changed keeps its seconds.
- PromptNote: "Logout" ends the login of this computer, not of all devices. Deleting asks in every list.
  The texts of versions are shown as they were typed, not as rendered Markdown.
- PromptNote, protected notes: they can be read, copied and marked, but not edited or extended. The
  original offers that and would store the new text unencrypted beside the encrypted one.
- Browse Tags counts the notes that carry exactly this tag and are not archived. The original counts every
  tag once.
- esa Search lists `starred:`; the original has a typing mistake there.
- Share a Quote puts `>` before every line of a longer selection.
- Voicenotes: `<br>` in transcripts becomes a line break.
- Mound: HTML typed into a post stays visible as text.

## Gaps

- The app does not run a command by the `interval` of its manifest. The Kimai item appears after its
  command was run once and then refreshes itself every 15 minutes and after every change made here;
  "Remove This Item" ends it.
- While Pile is running it keeps its list in memory and may write it back without the new post. The file
  of the post stays. Create posts while Pile is closed, or restart it afterwards.
- Mound lists the first 3000 posts of a journal, Voicenotes loads up to 5000 recordings.
- Advice Slip gives the same advice again within two seconds; the command says so.
- Dates are typed as text such as `2026-03-05 14:30`.
- Metadata panels show tags as plain text without their colours.
- Not tried with real accounts or programs: Kimai, PromptNote, esa, Voicenotes, Pile, a real browser tab
  and the macOS keychain. Test builds use a file in place of the keychain.

## Tests

`tests/test_protocol.py` runs every command. The web services are a local server and the journals are in
the folder of the test. The protected note in the tests was encrypted with Node.js, not with this code.
