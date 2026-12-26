# Lane web-03

Eight Raycast extensions as native Rust programs for Windows and macOS. None is limited to macOS. `src/kit.rs` holds what
they share (screens, rows, forms, faults) and `src/moment.rs` the date patterns of moment.js. `trovu` and `charged` have
folders of their own for their engines.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| trovu | `index` | none; a GitHub name for own shortcuts | Loads the shortcuts of trovu.net once and keeps them. The query `reload` fetches them again. |
| popicons | `browse-popicons` | none | Copies icons as SVG or JSX. The last loaded set also works without the network. |
| charged | seven commands, see below | none | Never signs or sends a transaction and never asks for a key. |
| invoice-generator | `generate-invoice` | API key of invoice-generator.com | Asks before sending, sends once, saves a new PDF in Downloads. |
| lucky-surf | `lucky-surf` | none | Uses the argument, else the selected text, else the clipboard. |
| ohdear | `index` | API token of the user | The monitors with problems come first. |
| 2fa-directory | `index` | none | Sites with a second factor, by category. |
| early-tools-news | `early-tools-news` | none | Three RSS feeds in one list. |

The commands of charged are `starknetConverterCommand`, `cairoBookCommand`, `starknetEcosystemSearchCommand`,
`starknetStatsCommand`, `starknetChadsCommand`, `starknetUtilsCommand` and `starknetTransactionBuilderCommand`.

## Dropped (2026-12-25)

- **anycoffee**: its domain is gone. The name does not resolve and the registry has no entry for it.
- **tynyfy**: its domain was registered again on 2026-11-24 and shows a parking page; https does not answer.

## Keys and tokens

- ohdear: the original signs in through Raycast. The public API of Oh Dear takes a token that every user can create at
  ohdear.app/user/api-tokens, and the port asks for that one.
- invoice-generator: the service refuses requests without a key today. A key is free for 100 invoices a month.
- Both are password settings, are sent only as a header, and are not sent on after a redirect.

## Safety

- trovu reads the files of a user as untrusted YAML: 512 KB for a file, limits on nesting and on what aliases may
  grow to, at most 20 namespaces in 10 rounds, and includes that point in circles end. Only http and https addresses
  are opened. What the user types is encoded; as a part of a host name it may only consist of the letters of one.
- charged calculates with whole numbers of any size. Hashes, conversions and calldata are tested against the answers of
  starknet.js 5.29.0, and the class hash of compiled contracts against 7.6.4.
- lucky-surf opens an answer only if it is an http or https address.
- popicons draws and copies only shapes; scripts, links and event handlers of a picture are left out.
- An existing invoice is never replaced: the next one is called `INV-7 (2).pdf`.

## Licence of the icons

Popicons are MIT-licensed. They are loaded when the command runs and are not part of the package. The licence is in
`popicons/licenses/POPICONS-LICENSE` and is named in `popicons/NOTICE`.

## Gaps

- ohdear and invoice-generator were tested only against local stand-ins, because they need an account.
- ohdear has no widgets, which Tezbar does not offer.
- charged, stats: the original took its figures from an interface of Starkscan that no longer exists, and the new one needs a
  key. The port reads the newest eleven blocks from a public node: transactions per second, the average fee in STRK and the
  number of blocks. The totals of transactions, events, messages, contracts and classes, the other speeds and the fee
  in dollars are missing.
- charged, chads: the list came from getcharged.dev, whose domain is gone. The command says so.
- charged, transaction builder: the original handed a transaction to a page of getcharged.dev. The port shows it to copy.
  Sepolia takes the place of Goerli, which was shut down.
- charged, class hash of a compiled contract: segments inside segments follow the rule of Cairo but were not compared with
  another program, because starknet.js 7.6.4 does not know them.
- charged loads chapters of the Cairo Book one by one from GitHub; the original has a copy of the book in its package.
- invoice-generator accepts decimals only with a point. Items that cost nothing are sent when they have a name, which the
  original left out.
- trovu: when a shortcut uses one name for two different placeholders, each keeps its own format. The original
  uses the format of the first for both.
- popicons: the link to the shop leads to popicons.cc.
- Analytics of the originals are left out.
