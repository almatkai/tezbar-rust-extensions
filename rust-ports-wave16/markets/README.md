# Markets lane

Thirteen Raycast extensions written again in Rust. `src/kit.rs` holds what they share (screens,
cached feeds, numbers, charts) and `src/tray.rs` the menu bar item; both started as copies from the
money lane. Checked with `python rust-ports-wave16/tools/verify.py markets`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Banca d'Italia Currency Converter | `index` | none | Days without rates (weekends, holidays, today before the afternoon) use the last day that has them, and the form says which. The last pair is remembered. |
| Blockchain Gas Tracker | `currentGas` | none, or an Etherscan key | The search field is the gas limit. If Etherscan refuses, a public node gives the fees and the view says so. |
| Coinbase Pro | `index` | API key, secret and passphrase of Coinbase Exchange | Only reads. A key with the View permission is enough. |
| CoinGecko | `index`, `calculate` | none | The list of coins is kept for a day. A search costs no request. |
| Coinpaprika | `coinpaprika` | none | The 1,500 largest coins, with favorites. |
| DEX Screener | `index` | none | |
| iCloud+ Global Pricing Comparison | `index` | none | Cheapest region first, compared in yuan as the service does. |
| Polymarket | `search-for-market`, `search-for-trader` | none | Only reads. |
| Splitwise | `add-expense`, `list-expenses` | Splitwise API key | Adding, changing and deleting ask first and are sent once. If the answer is lost, the message says to check before trying again. |
| Stock Lookup | `stock-lookup` | free Alpha Vantage key | |
| Stock Tracker | `index`, `menubar` | none | Menu bar, every minute. If Yahoo fails, the last prices stay with the reason. |
| Summation | `index` | none | Exact decimal arithmetic. Lines that are not numbers are skipped and counted. |
| Wise Quotes | `get-wise-quote`, `current-rate` | target currency | Menu bar, every 30 minutes. |

## What was checked

- Protocol tests against a local server: every command, its main actions, failure and recovery.
- The test build against the real public services on 2026-12-24: Banca d'Italia, Etherscan (Ethereum),
  CoinGecko, Coinpaprika, DEX Screener, api.owo.nz, Polymarket, Yahoo Finance and Wise.
- Only the shape of real answers, with single requests: Alpha Vantage, the three public nodes,
  Etherscan for Polygon and the prices of Coinbase Exchange.
- Not checked with a real account: Splitwise and Coinbase. Without a login both answered with the
  expected refusal. The shape of their data comes from the original source code and public
  documentation.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.

## Gaps

- **Coinbase Pro** is closed: pro.coinbase.com leads to Coinbase Advanced. Its API goes on as
  Coinbase Exchange, which is meant for institutions. Keys of coinbase.com or Coinbase Advanced do
  not work, so most former users cannot use this extension.
- **Blockchain Gas Tracker:** the addresses the original uses are gone (Etherscan's first API is
  switched off, api.polygonscan.com and api.bscscan.com do not answer). All networks use the second
  Etherscan API. It serves BNB Smart Chain only to paid keys, so there the fees are an estimate from
  a public node.
- **Stock Lookup:** the original sends an invented key when none is set. This port does not; it asks
  for a free one.
- **Polymarket:** the first Data API and the old price history answer "gone" (HTTP 410), so the
  second version is used. Ranks per category are in a trader's profile and not in the list, which
  would need nine more requests for each row.
- **Splitwise:** the currency is typed as a code, because a list of 150 currencies has no filter in
  a Tezbar form. Expenses with several payers or unequal shares cannot be changed, as in the original.
- **Wise Quotes:** after changing the target currency in the settings, run Show Current Rate once
  more to change the menu bar item.
- **Menu bar items on Windows** show their text in the tooltip and the menu, because the
  notification area has icons only.
- **Colors:** Tezbar shows list notes without color, so changes use signs and marks instead.
