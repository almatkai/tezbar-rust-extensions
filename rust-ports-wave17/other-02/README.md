# Lane other-02

Eleven Raycast extensions as native Rust programs for Windows and macOS. None of them is limited to macOS.
`src/kit.rs` holds what they share (screens, forms, rows, faults), `src/html.rs` turns web pages into markdown.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| must | `index` | Must username | Public watch list with posters, trailers and a filter for series and movies. |
| canvascast | `index`, `feed` | Canvas access token and domain | Courses, coming assignments, announcements, quizzes; modules with search, pins, recent items and passcodes. |
| checksum | `checksum`, `hashfile`, `hashtext`, `menubar` | none | 13 hash algorithms, computed here. The menu bar item has shortcuts and an entry to remove it. |
| kaalam | `index`, `now` | none | 24 date formats and the Unix time; `now` pastes the format from the settings. |
| squeeze | `advanced-squeeze` and six clipboard commands | none | The form shows a preview and remembers its options, not the text. |
| gitlab-docs | `index`, `docs`, `pajamas`, `svgs` | none | Uses the public searches of GitLab's own sites. |
| readwise-to-tana | `index` | Readwise access token | Copies highlights as Tana Paste, with a template and a sync history. |
| cpf-cnpj-generator | `cpf`, `cnpj` | none | Random valid numbers for tests. |
| sabnzbd | `show-queue`, `history`, `show-warnings`, `pause-queue`, `resume-queue`, `change-complete-action`, `shutdown`, `restart` | address and API key | Deleting, shutting down and restarting ask first. |
| snap-jot | `memo`, `dailyNote`, `listFiles` | notes folder | Adds to ordinary text files. Deleting a memo checks that its line is unchanged. |
| openstreetmap-search | `travel-home`, `travel-to`, `search` | home address | Only opens links in the browser. It never asks Nominatim or any other map server. |

## Dropped

- **popcorn**: finds and plays pirated films through Stremio add-ons and debrid services.
- **phind-search**: Phind closed in January 2026, as a tool directory and a user report say; its site answers HTTP 403.
- **codegeex**: the API host presents a certificate named `disabled-domain-tombstone` and closes connections.

## Gaps

- must, canvascast, sabnzbd and readwise-to-tana were tested only against local stand-ins, because they need an
  account, a server or a public list of a real user. For Must, the answers for a known, an unknown and a private
  user were checked live; the list of titles itself was not seen.
- gitlab-docs: page text opens on its own screen instead of beside the selected row, because the app does not tell
  an extension which row is selected. The search index of the design system refuses programs, so its pages come
  from the navigation file in the public repository of that site; the search covers titles and sections. The icons
  are kept for a week, the design pages for a day.
- readwise-to-tana: highlights are shown as plain text, not as markdown, and the preview of the template shows the
  saved version, as in the original. At most 5000 highlights of one source are loaded.
- canvascast: pictures inside a Canvas page that need a sign-in are not shown. "Copy Google Doc" is offered on a
  row only when Canvas sends the description with the list, and otherwise on the page of the assignment.
- cpf-cnpj-generator: company numbers end in branch `0001`, the head office; the original used `0000`, which no
  real company has.
- openstreetmap-search: the default travel mode of the original, `transit`, is not one of its choices, so the form
  starts with the car.
