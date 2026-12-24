# money-b

Ten finance extensions in native Rust. Exact amounts (shares, NEAR, stablecoins, wei) are whole
numbers all the way; only estimates that arrive as JSON numbers (exchange rates, wlthy figures)
use ordinary decimals.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| maybe | search-accounts, search-transactions | Address of your Maybe server, API key | Filter by account, add a transaction, delete one after a question. `http://` works for servers at home. |
| ducat | record-transaction | Integration key from Ducat | Sends the sentence once. Anything but a clear yes is reported as a problem. |
| kurslog | exchange-rates, check-rate, exchangers, favorites, quick-search | none | Favorites, hidden exchangers, amounts with limits, countries and cities for cash. |
| nif | nif | none | Checks the last digit first and only then asks the register. |
| vietqr-transfer | transfer-qr-generator | none | Shows the code in the app; the link can be copied or opened. |
| wlthy | net-worth, allocation, by-country, assets, debts, net-worth-menu-bar | Read-only key from wlthy, own server optional | The menu also works in the Windows tray and refreshes every hour. |
| average-saham-indonesia | average | none | Reads `9.500`, `9.500,25` and `106.97`. |
| bcassessment | search-address | none | The address can be typed before opening. |
| near-rewards | near-rewards | none | Two public nodes take turns. Up to ten saved accounts. |
| evm-toolkit | toolkit, explorer, arkham, metasleuth, bubblemaps, code, debank, zerion, eip, repository, simulate | Default network | Commands take the clipboard; the list `toolkit` has forms for typing. |

The wlthy menu keeps the key in an encrypted file on Windows and in the login keychain on macOS,
because the app does not pass settings to background work after a restart. Remove deletes it.

## Differences on purpose

- nif: the original never generates numbers, so nothing was left out. The register says "not active"
  about companies that plainly operate, so only "active" is shown.
- near-rewards: two of the four nodes of the original are gone (`1rpc.io/near`, `near.lava.build`)
  and were dropped. A missing price or a refused pool is said plainly instead of shown as zero. For
  accounts that stake directly the sum is called "Total in Pool", because it includes what was paid in.
- kurslog: hidden exchangers can be shown again, and favorites stay listed when they are not among
  the 100 popular directions.
- maybe: transactions without an own currency choice use the currency of the account.
- evm-toolkit: 32 bytes on the clipboard never fill the simulation form, as they can be a private key.

## What was tested

Protocol tests against a local server cover every command, and every networked extension is shown
to recover after a failure. On 24 December 2026 the ports of nif, bcassessment, vietqr-transfer,
near-rewards and kurslog also read from the real services. A real lockup account, and a real tray were not tested. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.

## Gaps

- evm-toolkit: links are limited to 4096 characters by the shared kit, so long calldata cannot be
  handed to Tenderly. The form says so.
- wlthy: after a change of the key or address, run the menu command once again. Assets stop at 2000.
- nif: codes of business activity (CAE) are shown without their names, as in the original.
- ducat, maybe and wlthy were tested against a local server only, because they need an account.
