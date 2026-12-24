# Money lane

Ten Raycast extensions written again in Rust. `src/kit.rs` holds what they share (screens, cached
feeds, numbers, charts) and `src/tray.rs` the menu bar item. Checked with
`python rust-ports-wave14/tools/verify.py money`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| UniRate Currency | `convert`, `rates` | UniRate API key | Past dates need a Pro key. The last pair and base are remembered until the default currency changes. |
| Metals Prices | `metals-prices` | metals.dev API key | Prices are kept for 12 hours. A normal opening costs at most two requests; longer averages are loaded on request, and the action says how many requests that takes. |
| DolarCripto AR | `index` | none | Menu bar, every 3 minutes, in Spanish. If a source fails, its last price stays and the menu names it. |
| RAM Prices | `show-market-trends`, `market-trends-menu-bar` | none | Kept for an hour. |
| Zacks Stock Ranking | `zacks-search`, `zacks-recents`, `zacks-quick` | none | Open, bid, ask, P/E and similar figures come from the feed's current block. The fields the original reads are from 2014. |
| Kalshi | `search-markets` | none | Volume belongs to each option, not to the whole event. Favorite topics from the settings are matched against titles, categories and tags. |
| MemRadar | `search-memory-prices`, `show-market-overview` | none | Kept for 4 hours. The data credit is always shown; an answer without it is refused. |
| TrustMRR | `list-startups`, `get-startup` | TrustMRR API key | Answers are kept for 5 minutes, because the service allows 10 requests a minute. Growth is shown as sent; the original multiplies it by 100. |
| Firefly III | `create-transaction`, `search-accounts` | Server address and personal access token | `http://` servers and servers in a folder work. A change is sent once and never repeated by itself. Amounts below 1 are allowed. |
| Gumroad Sales | `view-sales`, `view-products` | Gumroad access token | Sales are loaded page by page. |

## What was checked

- Protocol tests against a local server: every command, its main actions, failure and recovery.
- Real answers from the public services on 2026-12-24 with the test build: Zacks and Yahoo search,
  Kalshi, RAM Radar, MemRadar, CriptoYa and CoinGecko.
- Not checked with a real account: UniRate, metals.dev, TrustMRR, Firefly III and Gumroad. Without a
  key they answered with the expected refusal. The shape of their data comes from the original
  source code and public documentation.
- Not checked on macOS, and not looked at in the app window.

## Gaps

- **Gumroad:** no sign-in through the browser. That login belongs to Raycast, so a token is needed.
- **AI tools** of RAM Prices and TrustMRR are not included.
- **Firefly III:** only account types the API can create are offered (asset, expense, revenue, cash,
  liability). The original also lists internal types. At most 500 accounts are loaded.
- **Kalshi:** at most the 100 most traded options of an event are listed. The chart has no text
  inside the picture; a legend with colored marks is below it.
- **Menu bar items on Windows** show their text in the tooltip and the menu, because the
  notification area has icons only.
- **Colors:** Tezbar shows list notes without color, so price changes and buy states use signs and
  marks instead.
