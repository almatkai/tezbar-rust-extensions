# News B

Thirteen extensions for news sites, feed readers and developer communities.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `macrumors` | `macrumors` | none | Public feed with summaries. |
| `techcrunch` | `index` | none | Public feed with summaries. |
| `the-verge` | `the-verge` | none | Twelve sections with the feed addresses the site uses today; five of the original ones are gone. The last section is remembered. |
| `lobsters` | `index` | none | Tags, author with picture, link to the comments. |
| `latest-news` | `index` | none | Finds country and region of the connection on ipaddress.my, then reads the Bing News search page. When Bing has nothing for the region, it shows the country. Topics; ignored sources with a page to allow them again. |
| `new-york-times` | `nyt-popular-posts`, `nyt-top-posts`, `nyt-search-posts` | Free API key | Period and section are remembered. The search loads further pages. |
| `dev-to` | `search-article`, `create-article`, `search-reading-list` | API key from the DEV settings | Publishing an article and changing a published one ask first. Drafts open in the editor of DEV. |
| `v2ex` | `hot` | none; optional HTTP proxy | With a proxy every request goes through it, never around it. SOCKS addresses are refused with a message. |
| `v2ex-viewer` | `viewNodeTopics`, `viewLatestTopics`, `viewHotTopics`, `viewNotifications`, `viewToken` | Access token, names of nodes | Topics open as a page with their replies. Deleting a notification asks first. The two public lists also work without a token. |
| `feedbin` | `all-feeds`, `starred-entries`, `subscriptions`, `add-subscription`, `read-later`, `unread-menu-bar` | Email address and password | Unsubscribing asks first. `add-subscription` shows a form when there is no address to use. Summaries use the AI set up in Tezbar. The menu item keeps the sign-in encrypted on Windows and in the login keychain on macOS, and forgets it when it is removed. |
| `feedly` | `feedly` | Access token | Feeds by category, articles in place, Save to Read Later. |
| `y-combinator` | `search-companies`, `demo-day-countdown` | none | Batches include Spring and Fall. The countdown uses the date in the settings while it lies ahead, then the date announced on ycombinator.com. |
| `cricketcast` | `index`, `news`, `scores-menu-bar` | none | Scores and news from public feeds. The menu item updates every minute. |

On Windows a menu bar item sits in the notification area and shows its number or score in the tooltip.

Checked on December 24, 2026, on Windows: every command that needs no account was opened once against the real service, and all of them showed content.

## Gaps

- `cricketcast`: ESPNcricinfo answers the address with overs, batters and team badges with HTTP 403 (checked on December 24, 2026). The extension asks once per start, respects the refusal and shows which side is batting, taken from the title of the match.
- `demo-day-countdown`: both dates in the settings of the original are from April 2023. They are kept, but the announced date is what counts now.
- `v2ex-viewer`: "Show Token" is not offered, because secrets must not appear in views. The page shows the last four characters, and Copy Token copies the whole token.
- `latest-news` reads two web pages made for people. A new layout leads to a message or an empty list until the reader is adapted. The place comes from the internet connection, so a VPN changes it.
- `feedbin`: the debug action that copies raw data is not ported. Feeds have no site icons, because the original gets them from a third party that would learn which sites are read.
- `feedbin`, `feedly`, `dev-to`, `new-york-times` and the token part of `v2ex-viewer` were tested against a local imitation only, never with a real account.
- One list keeps at most 300 entries (Feedbin, DEV, V2EX topics, Y Combinator) or 200 articles (Feedly, The New York Times search).
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
