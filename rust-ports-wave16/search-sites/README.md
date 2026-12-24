# Search sites

Thirteen Raycast extensions as native Rust. Every command opens in the protocol tests; the services
were checked with a few public requests on 24 December 2026, without any account.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| bing-search | `search` | none | Suggestions from Bing. Earlier searches are kept until the command closes. |
| brave-search | `index` | none | Suggestions, a stored search history (can be off), and "Open in" for Brave, Chrome, Firefox and, on macOS, Safari. |
| brave-search-with-results | `index`, `imageSearch` | two Brave Search API keys | Results in a list or grid, "Open With..." for installed browsers, a separate history per command. |
| ecosia-search | `index` | none | Suggestions from Ecosia. Its server sometimes answers 504; the typed text can be searched anyway. |
| get-direct-link | `index` | none | Works on the clipboard. Also accepts the newer Dropbox `/scl/fi/` links and Drive resource keys. |
| github-users | `list` | none | GitHub allows about 10 searches a minute without a sign-in; the message says how long to wait. |
| google-advanced-search | `google-advanced-search` | none | A form that opens or copies the search address. |
| google-scholar | `search-articles` | none | A form with the last ten searches; the newest five are offered. |
| scira | `search-scira` | a Scira account in the browser | See Gaps. |
| search-regexp | `searchRegexp` | none | 49 patterns written for this port, and the ZIP code pattern of each country, stored for 30 days. |
| semantic-scholar | `index` | none | Papers, abstracts, DOI, and BibTeX from doi.org. |
| speed-dial | `list-rooms`, `add-room` | none | Rooms are stored on this computer only. |
| you-com-search | `search` | a You.com account in the browser | A form that opens the question in a chat mode. |

Removing one search from a history does not ask first. Clearing a history or removing a room does.

## Gaps

- **scira**: `https://scira.ai/api/raycast` answers 401 `Authentication required`, and the extension
  has no key to send. The command still asks, explains the refusal and opens the question on
  scira.ai. If the service opens again, the answer is shown in Tezbar.
- **semantic-scholar**: the public API answered 429 to every live request, because everyone without a
  key shares one limit. The answer format comes from its documentation and is covered by tests with a
  local server only. The original has no setting for a key, so this port has none.
- **brave-search-with-results**: not tried with a real key. A Suggest key and a Data for Search key
  are needed, as in the original.
- **search-regexp**: the original's address for ZIP codes (`i18napis.appspot.com`) answers 404. This
  port reads the same kind of data from Google's address files for Chrome. The patterns are not the
  original's, and "Try on regex101" fills in the pattern instead of opening a saved example.
- **you-com-search**: You.com redirects this address to its sign-in page. The draft that Raycast
  keeps when the form is closed is not kept.
- **scira**: its Raycast AI tool is not ported.
