# productivity-07

Eleven extensions for files, pictures, search and reading, in native Rust. All run on Windows and macOS.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| remove-background---replicate-api | `remove-background` | Replicate API token | Takes the selected picture, or one from a form. Up to 10 MB. The picture goes to Replicate, and every run is paid for, so a failed start is never repeated by itself. |
| qrcp | `receive`, `send` | None | A small web server that runs only while the view is open. It serves only the chosen files, and refuses requests that come from other websites. |
| photoroom-image-editing | `index` | Photoroom API key | Up to 100 pictures at a time, each up to 30 MB. Results go to the Desktop and never replace a file. |
| send-to-kindle | `send-to-kindle`, `preview-and-send-to-kindle`, `add-filter`, `my-filters`, `history`, `set-change-sending-method` | A mail account with SMTP whose address Amazon knows, or Amazon's Send to Kindle app | Makes an EPUB from the page in the browser. `send-to-kindle` shows the address and asks before it mails. A mail is tried once. |
| knowyourmeme | `search` | None | Pictures that may be unsafe for work are hidden until the setting shows them. |
| emojis-com | `search-emojis` | None | Copies the picture itself. |
| key-value | `index`, `reload-url-no-view` | A JSON file, or an address with a JSON list | Loaded pairs are in `raycast_key_value.json` in Downloads and come before the chosen file, as in the original. |
| repo-launcher | `index`, `settings` | A folder with projects | Opens projects with applications, with commands of your own, or on the web. |
| jotoba | `index` | None | |
| johnny-decimal | `search-areas`, `search-categories`, `search-ids`, `rebuild-index` | The root folder | `rebuild-index` replaces the index only when all folders could be read. |
| scratchpad | `index` | One of 22 known editors | |

Shared code: `src/kit.rs` has the screens, forms and network errors, `src/files.rs` saves files, `src/pictures.rs` fetches and
copies pictures, `src/html.rs` turns web pages into Markdown, `src/tab.rs` reads the address of the browser tab,
`src/secrets.rs` keeps the mail password (encrypted for the user on Windows, in the keychain on macOS).

## Dropped

- **corcel**: the service is gone. On 25 December 2026 `api.corcel.io` did not exist any more (asked at Cloudflare and Google),
  `app.corcel.io` and `docs.corcel.io` did not answer, and `corcel.io` showed only a page of a domain parking service.

## Different from the originals

- send-to-kindle asks before `send-to-kindle` mails, because that command has no window that shows the address. The preview
  shows the address, and refuses to send when it was changed since.
- emojis-com: the service has no filter for the kind of emoji any more, so that menu is gone.
- jotoba: example sentences are loaded only for the word whose details are open, not for every result.
- scratchpad also knows Notepad, because Windows has no TextEdit.

## What was checked

- Unit tests on both systems, and protocol tests with a local server for every command, with a failure and the recovery
  from it for every service. The mail server, the Kindle app, the editors and the browser were stand-ins.
- The search of emojis.com, Know Your Meme and Jotoba answered real requests. Replicate and Photoroom answered that a key is
  missing, so their addresses exist.

## Gaps

- **No real account, mail, Kindle, phone or browser was used, and no view was looked at in the app.** Before publishing, try
  send-to-kindle with a real mail account, qrcp with a phone, and Replicate and Photoroom with a key.
- repo-launcher on Windows: a command of your own opens in a visible console window that belongs to Explorer, so that an
  editor it starts stays open after Tezbar's window closes. Test builds start the command in the ordinary way, so
  **a successful start this way ran in no test**, only the failure of a missing program. On macOS such a command ends together with the view; applications are not affected.
- qrcp: Windows may ask whether the firewall lets the server through. Everybody in the same network who knows the address can
  use it while the view is open, as in the original.
- send-to-kindle loads the page without the sign-in of the browser, so articles behind an account do not work. Pictures in the
  AVIF format, and those written into the page itself, are left out.
