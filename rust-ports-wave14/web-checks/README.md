# web-checks

Ten extensions that look something up on the web. None needs an account or a key.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| grokipedia | Search Grokipedia | none | Articles with numbered sources; the search returns at most 50 results. |
| downdetector | Check Service Status | region preference | See "Gaps": the website refuses apps. Reports are sent once, after a confirmation. |
| similarweb | Show Website Data, History | none | Upstream has retired its lookups. Saved snapshots can be added from the clipboard, read, copied and deleted. |
| inspire-search | Search INSPIRE HEP | sort preference | Citations and references open as lists. BibTeX can be copied, or added to what is on the clipboard. |
| llms-txt | Search llms.txt, View History | none | The list comes from the public llms-txt-hub repository and is kept on disk for the hours set. |
| open-graph | Preview Open Graph, Preview Open Graph (Browser Extension) | none | Takes the address from the argument, a likely address on the clipboard, or a form. |
| url-parse | URL Parse | none | Keeps 200 URLs. Passwords in URLs are replaced by `***` before anything is shown or saved. |
| http-observatory | Scan Domain | none | The scan runs in the background; Mozilla's service took 8 to 16 seconds. |
| can-i-php | Functions and Features, Version Overview | version preferences | Data from caniphp.com and endoflife.date. |
| end-of-life | Check End of Life | none | Data from endoflife.date. |

`src/shared.rs` holds the screens, navigation and loading that all ten use, `src/html.rs` a small
HTML reader.

## Gaps

- **Downdetector.** The .com, .fr and .co.uk websites answered every request on 2026-12-24 with
  HTTP 403 and a Cloudflare browser check. The port does not get around it. It then offers the
  search page and the likely status page in the browser. Reading results, the chart and reporting
  are implemented, but were only tested with made-up pages.
- **Similarweb.** No live lookups, as upstream. Snapshots saved in Raycast are not moved over; they
  have to be copied there and added here one by one.
- **Preview Open Graph (Browser Extension).** Works on macOS only, for Safari and Chromium
  browsers. On Windows it says so, because Windows has no public way to ask for a tab's address.
- The macOS branch of that command has not been compiled or run.
- Website icons are not loaded; url-parse shows a symbol.
- Raycast AI tools are not ported.
