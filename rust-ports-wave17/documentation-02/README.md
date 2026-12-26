# documentation-02

Thirteen extensions that search documentation or work with a web service, for Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Code Smells | `index` | None | Browses the catalogue by obstruction, occurrence and hierarchy. |
| Backstage | `search-components` | Address of a Backstage; a token or a Google sign-in where it asks for one | Plain `http` works for a server at home or at work. The token goes to that server only. |
| .NET API Browser | `index` | None | Asks the search of Microsoft Learn. |
| Zod Documentation | `search-documentation` | None | Versions 4 and 3; the version is remembered. |
| Primer | `index` | None | Components of GitHub's design system with the props of their React versions. |
| Serverless Framework Docs | `index` | None | Opens the page in the browser. |
| Mandarin Chinese Dictionary | `find-textual-definition` | API key of the Taiwanese education cloud | Definitions with Bopomofo and Pinyin. |
| Axios Docs | `index` | None | The 14 pages of the documentation. |
| Directus | `directus` | None | Searches the public documentation with the search key of that site. |
| R Package Search | `index` | None | Copies the install command for five installers. |
| Trek | `view-all-basecamps`, `view-projects`, `quick-create-todo`, `create-todo-default-list`, `create-todo`, `schedule-meeting` | Client ID and secret of an application that the user registers at 37signals | Projects, to-dos, comments and meetings in Basecamp. |
| omg.lol | `create-paste`, `create-paste-clipboard`, `view-pastebin`, `create-purl`, `view-purls`, `create-status`, `view-statuses` | API key | Asks before something is deleted or replaced. |
| ImprovMX | `create-masked-email-address`, `add-domain`, `create-alias`, `create-smtp-credentials`, `open-dashboard`, `manage-domain-and-aliases` | API token | Domains, aliases, logs and SMTP accounts. |

A change in an account is sent once. When it fails, the extension says so and does not send it again. The one exception is Basecamp refusing an expired token: then nothing was changed, so the token is renewed and the change is sent once more.

## Dropped

- **Rehooks**: its site is gone. On 25 December 2026 `rehooks.pyr33x.ir` and `pyr33x.ir` did not exist at the DNS servers of Google and Cloudflare, `rehooks.dev` was not registered, and the author's repository was archived.

## Services

Checked with a few public read-only requests on 25 December 2026, without any account.

- The tables of Code Smells, Zod and Serverless are read from the source of the original on GitHub at a fixed commit and kept after the first load.
- .NET search, Primer, Directus, R Package Search and the emoji list of omg.lol answered with data.
- The dictionary, ImprovMX and Basecamp answered and refused a missing or made-up key.
- omg.lol answered requests that need no key.
- `axios-http.com` forwards to `axios.rest`, where the pages open.

## Differences from the original

- **Code Smells** spells "Occurrences" correctly, and **Axios Docs** leaves the emoji out of titles.
- **R Package Search** shows numbers as text, not as pictures from another service. The default installer comes first, and the setting that opens the bug page works.
- **Backstage** with Google sign-in needs an own OAuth client of the type "Desktop app" with its secret. The user pastes the address that the browser shows at the end.
- **Trek** uses an application of the user, because the original signs in through its author's. The user pastes the address that the browser shows at the end. People who are told about a finished to-do are really sent to Basecamp. A meeting that ends before it starts is an error; the original moves the end. Pictures of people are not shown.
- **omg.lol** needs an API key, because the original signs in through a server of its author. An address that was found automatically is also used in copied links. The names of emoji are loaded from `cdn.jsdelivr.net`.
- **ImprovMX** makes a random SMTP password when the field is empty and copies it without showing it. Forms for domains and aliases open in the same window.

## Gaps

- Nothing was tried with a real account of Basecamp, omg.lol, ImprovMX, Google or the dictionary, nor with a real Backstage. The tests use a local server with invented answers.
- **Trek** shows only accounts of the current Basecamp, because its requests work only there.
- The real clipboard, the browser and the look of the screens in Tezbar were not checked.
