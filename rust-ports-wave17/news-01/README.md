# News 01

Rust ports of eight extensions for feeds, books, reviews, documentation, code hosting and Salesforce. All run on macOS
and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `miniflux` | `add-subscription`, `search`, `read-recent-entries`, `open-miniflux`, `refresh-all-feeds` | Address and API key of a Miniflux server; a Readwise token to save entries | Reads, searches, stars and marks entries, and subscribes to feeds. |
| `pitchfork` | `reviews` | None | The newest album reviews from pitchfork.com. |
| `multi-force` | `index` | The Salesforce CLI (`sf`) | Opens Salesforce orgs in the browser, logs in to new ones and sorts them into sections. |
| `elixir` | `search-modules`, `search-functions` | None | The standard library of Elixir, from hexdocs.pm. |
| `hardcover` | `search-books`, `want-to-read-books`, `currently-reading-books`, `read-books`, `did-not-finish-books`, `manage-lists`, `create-list` | API key of a Hardcover account | Books, reading status, ratings and lists. |
| `send-to-e-reader` | `send-book` | The key on the screen of the e-reader | Uploads one book of up to 50 MB to bookdrop.cc. |
| `webkit-developer-docs` | `index` | None | The documentation on docs.webkit.org, read beside the list. |
| `forgejo` | `repo-search`, `notifications`, `user-repo-search` | Address and access token of a Forgejo server | Repositories and unread notifications. |

## Not ported

- `indiehackers`: every feed that the original reads on ihrss.io answers with 404, and issue 3 of the project behind
  the feeds says that the address now belongs to something unrelated.
- `google-finance`: the page no longer has the elements that the original reads, and Google answers programs that name
  themselves with a check for robots.
- `zero`: its only command shows a notice. Everything else in it is a tool for Raycast AI.

## Behaviour worth knowing

- `miniflux` and `forgejo`: the address in the settings is checked before anything is sent. The key travels only in a
  header and only to that server; a redirect is not followed but shown as a problem. Plain http works if the setting
  says `http://`, for a server at home, and the setting warns about it.
- Changes, such as marking an entry, a new subscription, a rating or an upload, are sent once. Without a clear answer
  the screen says that the change may have arrived and where to look.
- `hardcover`: removing a book from a shelf or a list and deleting a list ask first, as in the original.
- `multi-force`: the original brings Salesforce's own library, which shares its log-ins with the Salesforce CLI. The
  port starts the installed CLI, so it never keeps a token. The one-time address that opens an org goes to the browser
  and nowhere else. Stored orgs are shown at once and compared with the CLI in the background.
- `elixir`: a short form of the search index is kept and compared with the published one once a day. No Elixir code is
  run, neither here nor in the original.
- `send-to-e-reader`: the service of the original, send.djazz.se, is now bookdrop.cc. The form says where the book goes.
- Keys and tokens are password settings. Tests check that none is in a view, a host call or a file.

## Gaps

- Nothing was tried with a real account, server, e-reader or Salesforce org. The tests use canned answers and a
  stand-in for the Salesforce CLI.
- `multi-force` needs an installed `sf`, which the original does not. The log-in in the browser has to be finished
  within 280 seconds, because Tezbar ends a command after five minutes.
- `miniflux`: the original refreshes all feeds once a day by itself. Tezbar does not start commands on a schedule, so
  `refresh-all-feeds` runs only when it is chosen. Signs take the place of the feeds' icons, and at most 200 entries
  are loaded.
- `send-to-e-reader`: there is no progress in percent, and the time limit goes up to 280 seconds.
- `elixir`: the original contains a copy of the documentation and works offline. The port shows the current one, so the
  list needs a connection the first time, and the text of an entry needs one every time.
- `pitchfork` reads the page of the website, so a new design can break it. The screen then says so and offers the page.
- `forgejo`: "Least Recently Updated" works here; the original misspells the value, so its server ignores it.
