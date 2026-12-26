# Lane other-05

Thirteen Raycast extensions as native Rust programs for Windows and macOS. None was dropped and none is limited to
macOS. `src/kit.rs` holds what they share (screens, rows, forms, faults, a line chart), `src/tray.rs` keeps the menu bar
item of Zerion and `src/secrets.rs` the key it needs.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| dropstab | `search-crypto`, `search-wallet`, `gas-tracker`, `macro-view`, `gainers-and-losers`, `exchange-search` | none | Two commands have no source any more, see "Services". |
| zerion | `my-wallets`, `address-info`, `find-token-or-address`, `menu-bar-wallet`, `collection`, `favorites`, `top-gainers`, `top-losers`, `market`, `top-movers`, `trending-tokens`, `stocks`, `perps` | own Zerion API key (new setting) | Public addresses only. The commands that open the website need no key. |
| coin-caster | `token-prices` | none | |
| bookstack | `search-command`, `show-all-books`, `show-all-shelves` | address, token ID, token secret | The token goes to that address only. Plain http is allowed for a home server. |
| yomicast | `translate`, `update-dictionary` | the dictionary is downloaded once | See "Dictionary". |
| ricescore | `index` | none | |
| clipyai | `clipyai` | OpenAI API key | See "Clipyai". |
| svg-studio | `index` | none | See "SVG". |
| swiss-ov | `search-connection`, `connection-history` | none | |
| klu-ai | `search-actions`, `send-prompt` | Klu API key | |
| mempool | `index` | none | |
| ios-resolution | `list-all-devices` | none | The table is read from the original's repository and kept for use without a network. |
| china-ip-address | `ip` | none | |

## Services

- zerion: the original gets its key by a sign-in that is registered for Raycast. This port asks for the user's own free
  key (https://dashboard.zerion.io). It is sent as a header to `api.zerion.io` only; the item in the menu bar keeps a copy
  in the login keychain on macOS and in an encrypted file on Windows. ENS names come from ensdata.net, without the key.
- dropstab: `gas-tracker` and `macro-view` read two addresses of dropscapital.com that answer 404 now, while the site
  itself is alive. Both commands say so, link to DropsTab, and work again if the addresses come back.
- china-ip-address: Taobao tells the address only to visitors from mainland China; elsewhere the row explains that.

## Dictionary

- The words are JMdict by the Electronic Dictionary Research and Development Group, CC BY-SA 4.0, in the JSON edition of
  https://github.com/scriptin/jmdict-simplified, the source of the original. The package does not contain them. The list,
  every page of a word and "About the Dictionary" name the source and the licence.
- The archive (15 MB) is read as a stream into a SQLite file with an index for kanji, kana and English. A new edition
  replaces the old one only when it is complete, and the download can be cancelled.

## Clipyai

- The offered models are GPT-6 Luna (default), GPT-6.1 Terra and GPT-6.2 Sol. Those of the original are switched off or
  will be soon (https://platform.openai.com/docs/deprecations).
- The clipboard is read when the command opens and shown there. It is sent only by an action the user starts.
- The history keeps the prompt, the clipboard contents and the answer on this computer. Its headline says so, "Clear
  History" deletes all of it with the pictures, and a limit of 0 keeps none. Chats are not kept, as in the original.

## SVG

- `resvg` draws the picture. It knows no scripts; links to files and addresses are not opened, and embedded pictures are
  limited. Code (2 MB), pixels and time are limited too.
- An SVG that names no width or no height gets 500 pixels for it, as in the original.
- PNG files get a name of their own in Downloads and never replace a file.

## Gaps

- Never tried with a real account: zerion, clipyai, bookstack and klu-ai were tested against stand-ins only. Klu's servers
  answered 403 from this network, which may be a block of the network; no notice of a shutdown was found.
- The app does not tell which row is selected. So the chart of a coin (coin-caster) and the details of a token (zerion) are
  pages of their own behind "Show Chart" and "Show Details".
- zerion: the AI tools are left out. The history filter searches the transactions loaded so far, 2000 at most. The history
  has no address of its own for a network without an explorer; it opens the wallet's history at Zerion.
- svg-studio: the original edits in a browser page with a live preview and zoom. Here code and picture are two pages.
- yomicast: the app does not run commands on a schedule, so the weekly update has to be started by hand.
