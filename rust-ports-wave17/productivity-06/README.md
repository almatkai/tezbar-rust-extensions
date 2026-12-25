# productivity-06

Nine note, research, calendar and web extensions, in native Rust. All run on Windows and macOS, except focus-anchor.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| roam-research | `index`, `random`, `search`, `new-graph`, `quick-capture`, `instant-capture-default-graph`, `manage-templates`, `create-graph-quicklink`, `outbox-view`, `outbox-retry` | An API token for each graph, entered in Add Graph | Tokens are encrypted on Windows and kept in the keychain on macOS. |
| notion_researcher | `addPaper`, `createDatabase`, `addConcept` | Notion token and database ids; OpenAI and Readwise keys are optional | Papers come from arXiv, references from Semantic Scholar, explanations from `gpt-6-luna`. |
| cron | `index`, `time` | None | A page for each day with holidays (date.nager.at), place (ipapi.co) and weather (wttr.in). |
| quick-web | `index`, `add_url`, `edit_url_list`, `edit_arg_list`, `export_configs`, `import_configs` | None | Takes the JSON that the original exports. |
| rapidcap | `view-all-cards`, `create-card` | A JSON file for the cards | Keeps fields it does not know. A file with other content is never changed. |
| laravel-tips | `random`, `search`, `sync` | None | Loads the tips of LaravelDaily/laravel-tips from GitHub once; Sync Tips loads them again. |
| inkdrop | `search-notes`, `create-note` | Inkdrop with its local HTTP server switched on | |
| ollama-mind-map-generator | `generate-mind-map` | Ollama with one model | The page needs the internet when it opens: it loads markmap from jsDelivr, as in the original. |
| focus-anchor | `index` | The Focus Anchor app | **macOS only**, because the app exists only there. |

Shared code: `src/kit.rs` and `src/task.rs` (background work) join helpers of `productivity-01` and `productivity-03`.
`src/secrets.rs` holds the Roam tokens.

## Nothing is made twice

- **Roam**: a note is written to the outbox as "not confirmed" before it is sent. Only an answer from Roam changes that.
  A note without an answer is never sent again by itself. Retry looks for it in the graph first, and then asks the user.
- **Notion**: before a paper is added, and after a lost answer, the database is searched for its address. Concepts and
  the research database are searched for one of the same name from the last ten minutes.
- **Inkdrop**: the id of a note is chosen before it is sent, so a second try finds the first one.
- **RapidCap and Quick Web**: a form that was saved is replaced, so a second press finds nothing to do.

## Dropped

- **vaib** works only through chatanywhere.app. On 25 December 2026 `/api/chat` answered every request with a redirect
  to itself (HTTP 308). The Web Archive has the same redirect from March to July 2025. There is no setting for another service.

## Different from the originals

- roam-research: the page for connection tests and the default parent block are called "Tezbar" instead of "Raycast".
  A form offers the 500 pages that were edited last; any other page can be typed.
- notion_researcher uses the current Notion API (`2026-03-11`) and a current OpenAI model.
- cron: `monthDetails` and `monthSignal` are gone, because the original never uses them. Other settings have corrected
  texts. Numbers are drawn as lines, because Tezbar draws pictures without fonts.
- laravel-tips: the original brings a program along. The port does that work itself and still runs an own program
  that is set under Binary Path.

## Gaps

- **Sync Outbox does not run by itself.** The manifest asks for every ten minutes as in the original, but Tezbar does not
  start commands on a schedule. The user starts it, or uses Retry in Capture Outbox.
- **Never tried with the real service or program**, for lack of an account or the app: Roam Research, Notion, OpenAI,
  Readwise, Inkdrop, Ollama and Focus Anchor. Roam comes first: the question whether a note has arrived is our own.
- focus-anchor: focusanchor.com no longer answers, and no other download was found. It helps only people who have the app.
- An own program for laravel-tips was tested only on macOS, with a stand-in.
- No view of this lane was looked at in the app.
