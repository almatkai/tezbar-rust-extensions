# links-b

Thirteen extensions for links, bookmarks and notes. `src/kit.rs` holds what they share: the stack of
screens, failure pages with Refresh, confirmations and rows. It is adapted from wave 15 `small-links`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| coda-bookmarks-search | `index` | Coda token, document ID, table ID | Reads the columns `name` and `url` in any case, up to 5000 rows. Shows the last list, with a notice, when Coda cannot be reached. |
| doppler-share-secrets | `index`, `clipboardSecret`, `search-projects` | Access token, only for `search-projects` | Asks before a secret is uploaded. Values in the project browser stay hidden until Show Values. |
| dub | `shorten-link`, `search-links` | API key of one workspace (new setting) | Takes the address from the argument, the selection or the clipboard. Delete asks first. |
| excalidraw | `import-new`, `open-saved`, `remove-saved`, `open` | None | A private list of canvas links. |
| gistly | `get-insights`, `get-transcript`, `get-summary` | Optional API key | Video details come from YouTube. Without them the text still shows. |
| matter | `index`, `bookmark-url` | Matter token | The original sent "favorite" for both directions; removing works here. |
| open-in-json-hero | `index` | None | Asks before the upload. Sends the copied text unchanged, so big numbers and key order survive. Own servers may use `http`. |
| pinboard | `addBookmark`, `searchBookmarks`, `searchBookmarksWithConstantTags` | API token | Loads the collection at most once in five minutes unless you refresh, because Pinboard limits this. Asks before it replaces a bookmark. |
| save-to-cubox | `save-to-cubox` | Personal API address | |
| send-to-flomo | `send-to-flomo` | Personal API address | |
| share-my-code | `create`, `get`, `recent` | None | Uses the current protocol of the website; the address the original reads from now only redirects. Asks before publishing. |
| tldraw | `create-project`, `add-existing-project`, `list-projects` | None | See Gaps. |
| whimsical | `info` | None | See Gaps. |

## Checked

- `verify.py links-b`: unit tests, clippy, protocol tests against a local server, production build and
  import into Tezbar beta.35 on Windows. No protocol test reaches a real service.
- On 24 December 2026, public requests without credentials: Coda, Doppler, Dub, Matter and Pinboard
  answer with their normal refusal. The Cubox, flomo, JSON Hero, Excalidraw and Whimsical websites load.
  Gistly returned a real transcript and real insights.

## Gaps

- **Not tried with a real account:** Coda, Doppler projects, Dub, Matter, Pinboard, Cubox and flomo.
  Creating a Doppler link, a JSON Hero page or a ShareMyCode page was also not tried on the real service.
- **gistly, `get-summary`:** without a key Gistly answered HTTP 200 with an empty list for three
  different videos. The command then says that the summary is empty. Not tried with a key. Also without a
  key, a small daily limit applies (HTTP 429), and the command says so.
- **tldraw, `create-project`:** the original invents an address such as `tldraw.com/r/aycast_...`. In the
  source of tldraw these rooms are read-only now, and new ones cannot be made. The command opens
  `tldraw.com/new` and saves the name; you add the address of the board later in `list-projects`.
- **whimsical:** the extension is a tool for Raycast AI. Its only command explains this and links to the
  Whimsical website. It does nothing else in Tezbar.
- **dub:** the original signs in through Raycast. Here one API key means one workspace; another
  workspace needs another key.
- **share-my-code:** the language is a simple guess. The names are limited to letters and digits, as on
  the website.

During research, one request to the address the original uses for checking a name
(`code_check.php?slug=zzqqxx19`) created an empty page on sharemycode.fr. By the website's own code, empty
pages are deleted at midnight. The extension always says whether it only looks or wants to create.
