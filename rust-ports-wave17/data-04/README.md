# Data 04

Rust ports of 13 extensions for texts, health data, uploads, development and searches.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `lipsum` | `generate-dummy-text` | None | Japanese or English, up to 10,000 characters. The words are our own. |
| `tiktoken` | `encode`, `decode` | None | Takes the selected text. All six encodings of the original. |
| `wrap-unwrap` | `wrap-text`, `unwrap-text` | None | Takes the selected or copied text and pastes or copies the result. |
| `privatebin` | `create` | Address of a PrivateBin server | Text and one file of up to 20 MB, encrypted on this computer. |
| `ultrahuman` | `ultrahuman-summary`, `ultrahuman-summary-yesterday`, `ultrahuman-sleep` | Personal API token; an email address only for data somebody shares | |
| `laravel-shift` | `generate-shift` | Token of a Shift for Docker license | Writes the command for PowerShell on Windows and for a POSIX shell on macOS. |
| `uploaderx` | `manage-cloud-providers`, `upload-files`, `recent-uploads`, `upload-clipboard` | Keys of an S3-compatible storage or BunnyCDN, entered in the extension | |
| `raycast-diki` | `index` | None | |
| `devpod` | `workspaces-manage` | Path of the DevPod program | |
| `rocket-chat` | `search`, `set-status` | Server address, user ID, personal access token | |
| `unogs` | `index` | RapidAPI key with a subscription to uNoGS | |
| `logtail` | `query-logs`, `saved-queries`, `add-metadata`, `metadata` | Telemetry API token of Better Stack | |
| `foodle-recipes` | `recipe-for`, `recipe-with` | None | |

All of them run on Windows and macOS. None needs a program that exists only on macOS.

## Dropped

- `curto-io-url-shortener`: the service is gone. `curto.io`, `api.curto.io` and `www.curto.io` do not
  exist in the DNS of Google and Cloudflare, the registry knows no such domain (RDAP 404, while
  `raycast.io` answers 200), and the last copies of the Internet Archive lead to a farewell page.

## Changes

- `tiktoken`: a vocabulary is loaded from OpenAI's public storage when it is first needed, checked
  against the SHA-256 that tiktoken itself expects, and kept. Later uses are offline.
- `wrap-unwrap`: a code span inside a link stays as it is; the original damages it. The setting "Pop to
  Root" is left out, because Tezbar has nothing to go back to.
- `ultrahuman`: the interface of the original still exists. The email address is optional now, as the
  current documentation has it.
- `logtail`: Logtail is now Better Stack Telemetry, and the address the original asks now ends
  in HTTP 404. The current interface takes SQL and always wants a time range. The port translates the
  query language of Live Tail (fields, comparisons, patterns, `AND`, `OR`, parentheses, simple
  searches) into SQL and has a menu for the time range, set to 24 hours.
- `rocket-chat`: finds teams and channels on servers before and after version 7, which changed how they
  are asked for.
- `laravel-shift`: the screen shows dots in place of the Docker token and says that the copied command
  contains it.

## Questions, secrets and addresses

- These ask first, once, with "Cancel" as the default: stopping and deleting a DevPod workspace,
  deleting a storage in UploaderX, clearing the history of Diki.
- UploaderX looks whether the names are taken before it uploads. If one is, or if the storage does not
  tell, one question lists those files. The form says where the files go and who can open them. After a
  lost connection the error says that the file may have arrived. Nothing is ever deleted in a storage.
- The storages of UploaderX with their keys, and its last fifty links, are encrypted for the current user
  on Windows (DPAPI) and kept in the login keychain on macOS. A saved key is never shown again.
- The key of a paste is only in the copied link. It is not on the screen, in an error or in a request.
- Options of a DevPod provider whose names sound like a key or token are shown as dots.
- Rocket.Chat, PrivateBin and S3 servers need `https://`. Plain `http://` is accepted only for
  addresses in the own network.

## Gaps

- `uploaderx`: `upload-clipboard` uploads copied images only. Tezbar tells extensions that files were
  copied, but not which ones; the command says so and points to `upload-files`. An upload has at most
  280 seconds and 5 GB per file.
- `ultrahuman`: the original also writes the scores behind the command in the launcher. Extensions
  cannot do that here.
- `laravel-shift`: offers the Shifts of the original. The website names newer ones, but not their codes.
- `foodle-recipes`: no small pictures in the list, because the `robots.txt` of Foodle does not allow
  programs to load them. A recipe whose website has no data for search engines, or refuses programs,
  can only be opened in the browser.
- `logtail`: longer time ranges can be refused by Better Stack; its message is shown.
- `rocket-chat`: pictures of people and rooms are shown only for servers with `https://`.
- Extensions cannot change the text in the search field, so typed text stays there when another screen
  of the same command opens.

## Tests

- Unit and protocol tests run on macOS (in a sandbox) and on Windows, against local stand-ins for every
  service, a script in place of DevPod, and synthetic clipboards and selections. No account was used, so
  uploads to a real storage and answers for a real token are not tested.
- `tests/tiktoken`: token numbers made with OpenAI's code in the npm package `tiktoken` 1.0.22. The small
  vocabularies there are the parts of the published files that these texts need.
- `tests/wrap`: results of the original extension's own code. `tests/privatebin`: pastes encrypted by
  Node.js; the protocol tests also decrypt what the port sends, with a separate implementation in Python.
- The signature of S3 requests and links is tested with the examples Amazon publishes, and checked again
  in the protocol tests by a stand-in that refuses a wrong one.
- Checked with a few public requests without an account: Diki, Foodle, the vocabularies of OpenAI, and
  that the addresses of Ultrahuman, uNoGS and Better Stack exist.
