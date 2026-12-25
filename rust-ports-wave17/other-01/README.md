# other-01

Eleven extensions for documents, developer tools and web services. All of them run on macOS and Windows.
`src/kit.rs` holds what they share: the stack of screens, failure pages with Refresh, confirmations and
rows. It is adapted from wave 16 `links-b`. `src/stream.rs` reads answers that arrive line by line, and
`src/tools.rs` finds and starts programs.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| lark | `search-docs`, `search-minutes` | Lark or Feishu, or an own domain | Signs in with a QR code for the Lark app. The session is stored encrypted. Asks before it removes a recent entry or signs out. |
| lark-applink | eleven `open_...` commands | Lark or Feishu | See Gaps. |
| feishu-document-creator | `docx`, `base`, `sheet`, `mindnote` | Lark or Feishu | Opens the page that makes the document. |
| flutter-documentation-search | `index` | None | Downloads the index of api.flutter.dev (2.6 MB) at most once a day. The saved copy works offline. |
| sketch | `searchDocuments`, `searchProjects` | Email and password of a Sketch account | The sign-in stays in memory. The names of the last lists are kept on disk for offline use; "Delete Saved Lists" removes them. |
| clash | `index`, `mode` | Address and secret of a Clash controller, added in the extension | Secrets are stored encrypted. Overview, modes, proxies, rules, connections and logs. |
| node-js-evaluate | `index` | Node.js | Runs code on "Run Code", or while you type if the setting is on. Stops after 8 seconds. |
| kubectx | `context` | `kubectx` or `kubectl` | Works with `kubectl` alone too. |
| huggingcast | `summarize`, `ask-question`, `conversations`, `models`, `import-data`, `export-data` | Hugging Face token that may call Inference Providers | Answers arrive bit by bit and can be stopped. Uses the current address of the service; the one in the original no longer exists. |
| binance | `index` | API key and secret; reading rights are enough | Only reads. Corrects a computer clock that is wrong. |
| color-hunt | `index` | None | Favorites stay on this computer. A like goes to colorhunt.co, so it asks first. |

## Dropped

Checked on 25 December 2026 without credentials:

- **airport:** `app.airport.community` answers HTTP 402 `DEPLOYMENT_DISABLED`, both the site and its API.
- **designer-news:** `/api/v2/stories` and the feeds answer 404. The Raycast extension is only a notice that it
  is deprecated.
- **dia-skills:** `diabrowser.com/skills` and the pages below it redirect to the home page.

## Checked

- `remote.py other-01`: unit tests, clippy, the protocol tests and the production build on macOS, and unit tests,
  clippy and the protocol tests on Windows. No test reaches a real service, a real Clash or a real cluster.
  Node.js is the real program.
- On 25 December 2026, public requests without credentials: the Flutter index, Color Hunt lists and details, the
  Hugging Face model list, Binance prices, the start of a Lark QR sign-in, the Lark link pages, and the refusals
  of Sketch, Hugging Face, Binance and Lark for a missing or wrong sign-in. Sketch accepted the form of the queries.

## Gaps

- **Not tried with a real account:** Lark after the QR code is scanned, Sketch, Hugging Face answers and
  summaries, and the Binance portfolio. Also not tried: a real Clash, a real cluster, and a like on Color Hunt.
- **lark-applink:** links open in the browser, which hands them to the Lark app.
- **sketch:** accounts that sign in through a company (SSO) have no password that works. "Open in Sketch" and
  "Copy Sketch URL" exist only on macOS, like the Sketch app.
- **clash:** connections are asked for every second and logs are read as a stream; the original uses websockets.
- **huggingcast:** the default chat model is Llama 3.1 8B, because the service no longer offers the Llama 3 8B of
  the original. One of the three old summary models was left out of the default setting.
- **color-hunt:** the pictures show no color codes; those are in the details. There is no cache to clear.
