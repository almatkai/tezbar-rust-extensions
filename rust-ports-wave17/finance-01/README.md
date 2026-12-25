# Finance 01

Rust ports of 8 extensions for budgets, bank accounts, test data, email aliases, shell aliases and
breathing.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `raynab` | `activeBudget`, `transactions`, `transaction`, `scheduleTransaction`, `accounts`, `budget`, `unreviewed` | Personal access token of YNAB, then a budget | Finds, adds, splits, edits, approves, deletes and schedules transactions and changes the amount of a category. `unreviewed` is a menu bar item. |
| `mercury` | `view-transactions`, `search-transactions`, `view-cards`, `view-statements`, `menu-bar-balance` | One API token for each organization, added in `view-transactions` | Only reads. Exports transactions as CSV, Markdown or text and saves statements and wire details to Downloads. |
| `wise-accounts` | `get-profiles`, `get-balances`, `get-transactions`, `display-balances` | API token of Wise with read access | Only reads. `display-balances` is a menu bar item. |
| `monzo` | `show_accounts`, `transfer_money` | An own OAuth client from the Monzo developer portal, then sign-in in the browser | Moves money only between an account and a pot of the same user. |
| `fake-financial-data` | `copy-account-number`, `copy-iban`, `copy-sort-code`, `copy-swift`, `menu-bar-commands` | None | Random values for test forms. An IBAN has a valid checksum. |
| `hide-mail` | `index`, `create`, `list-emails` | API key of HideMail | Another server with the same API can be set. It is always reached over HTTPS. |
| `shell-alias` | `alias`, `create-alias` | One line in `.zshrc`, added after a press on the button | zsh only. Aliases are kept in `~/.raycast_shell_aliases`, as in the original. |
| `just-breathe` | `start-breathing` | None | Four seconds for each side of the square. |

## Changes and questions

- Creating, changing, approving, deleting or scheduling a transaction, changing a budget and moving
  money each show the amount and the names first. "Cancel" is the default answer. Deleting a shell
  alias, removing a Mercury login and signing out of Monzo ask too.
- A change is sent once and never repeated. A second press of the same key does nothing. Only reads
  are repeated, at most twice, after HTTP 429, 502, 503 or 504.
- When no clear answer comes back, the extension says that the change may have gone through. For
  Monzo, trying the same transfer again sends the same `dedupe_id`. YNAB has no such mark here, so
  the next question warns that a second transaction could be made.
- Amounts are whole cents, or thousandths for YNAB. No amount is calculated in floating point.
- `shell-alias` replaces one line and keeps every other byte of the file. Files are written whole and
  then swapped in; links and access rights stay.

## Secrets

- Mercury tokens and balances, the Monzo sign-in, and what the menu bar items need to sign in are
  encrypted for the current user on Windows (DPAPI) and kept in the login keychain on macOS. The
  other keys stay in the settings of Tezbar.
- The Mercury token is only sent to `api.mercury.com`, not to the storage server of the statements.

## Gaps

- `raynab`: a scheduled transaction takes one category, because YNAB has no scheduled splits in its
  API. The date, amount and categories of an existing split cannot be edited, and reconciled
  transactions are not edited at all. Categories for credit card payments cannot be chosen.
- `raynab`: editing keeps the cleared status; the original reset it.
- `monzo`: the amount is typed in pounds, with or without pence. Monzo needs an own OAuth client, and
  after the sign-in the address of an empty page has to be pasted, because Tezbar has no redirect
  page for it. Access must also be allowed in the Monzo app.
- `mercury`: at most the 500 newest transactions are read for each login or account. Nothing freezes
  or changes a card. The desktop widgets, their option to hide balances, and the AI tools are not
  included. Treasury is slow, so its last saved value can be shown until the new one arrives.
- `fake-financial-data`: the menu bar item copies without a notice.
- `shell-alias`: on Windows it works only when `SHELL` names zsh or a `.zshrc` exists in the home
  folder.
- Unit and protocol tests ran on macOS (in a sandbox) and on Windows, against local stand-ins for the
  services and the app, with invented accounts and shell files made for the test. Nothing was tried
  inside Tezbar itself.
- Never tried with a real YNAB, Mercury, Wise, Monzo or HideMail account. For YNAB, the public API
  description was compared and the address answered without a token. The others were not contacted.
- AI tools are not included.
