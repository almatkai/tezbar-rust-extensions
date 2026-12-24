# fun-b

Thirteen Raycast extensions in native Rust. Only Crunchbase needs a key; Ingredients Lister needs an
AI model in Tezbar.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| better-deal | `index`, `view` | none | Price per item and per unit size. Keeps the last five products and marks the cheapest one that can be compared. Asks before it deletes. |
| crunchbase | `index` | API key of a Crunchbase plan (new setting) | Without a key it offers the settings and the search on the website. See Gaps. |
| developer-excuse | `index` | none | Pastes one of 60 excuses written for this port, never the same one twice in a row. |
| ingredients-lister | `index`, `youtubeVideoIngridients` | AI model in Tezbar | Reads the selected text or a YouTube video. Without a selection it asks for the text. |
| is-it-toxic-to | `index` | connection | 471 plants that are toxic to cats, dogs or horses, from a public copy of the ASPCA list. |
| minecraft-crafting-recipes | `search-recipes` | connection for the first use | Recipes of the newest Minecraft release in PrismarineJS/minecraft-data. Keeps them for a week. |
| nfl-information | `nfl-schedule`, `nfl-news`, `nfl-team` | connection | Public feeds of ESPN. |
| office-quotes | `index` | connection for the first use | Loads the quotes once from the original extension's public repository. |
| ratio-calculator | `calculate-ratio` | none | Solves, compares and simplifies with exact fractions. |
| social-network-trends | `search-trends-of-social-network`, `search-trends-of-social-network-menu-bar` | connection | Six Chinese networks. The menu refreshes every ten minutes. |
| truth-or-dare | `play` | connection | Asks only for the ratings chosen in the settings. |
| type-the-alphabet | `typethealphabet` | none | Time per letter, and the best time is kept. |
| useless-facts | `random-useless-fact`, `today-s-useless-fact` | connection | Facts from uselessfacts.jsph.pl. |

## Services that are gone (checked on 24 December 2026)

- **Crunchbase search index.** `ms-dbba6af2f023-106.sfo.meilisearch.io` answers with HTTP 404,
  "Instance does not exist or is not ready yet". The port uses Crunchbase's own API instead, which
  answers HTTP 401 without a key.
- **minecraftcrafting.info** redirects to minecraftskins.net. The port uses PrismarineJS/minecraft-data.
- **tenapi.cn** answers with HTTP 502 for the trends of Weibo and Zhihu, the two that were tried. The
  port reads Zhihu, Douyin, Baidu, Toutiao and Bilibili from the networks themselves, and Weibo from
  the open service 60s.viki.moe, because Weibo refuses apps (HTTP 403).

## Checked

`python rust-ports-wave16/tools/verify.py fun-b` on Windows. The protocol tests use a local server
and synthetic clipboard, paste, dialog, AI and menu calls. A few public requests confirmed that the
other services answer and which fields they send.

## Gaps

- crunchbase: no search with a real key was tried. The answers in the tests follow Crunchbase's
  documentation. The address of the website search was not confirmed, because the site refuses
  automated requests.
- ingredients-lister: YouTube sent an empty caption file in the check, so the ingredients usually
  come from the description. A video without a useful description needs a pasted transcript.
- minecraft-crafting-recipes: the data has no item descriptions and no pictures. The grid is drawn
  with letters.
- social-network-trends: a menu entry can only be opened, not copied. Changed menu settings count
  after the menu command is run again.
- type-the-alphabet: the host cannot empty the search field, so after a reset the old letters stay
  there. They do not count. The clock on screen moves twice a second; the times are exact to when the
  key press reaches the extension.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
