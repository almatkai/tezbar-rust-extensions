# Lane other-04

Eleven Raycast extensions as native Rust programs for Windows and macOS. Two of the thirteen were dropped; none is
limited to macOS. `src/kit.rs` holds what they share (screens, rows, forms, faults), `src/markup.rs` reads HTML and
XML, `src/process.rs` and `src/places.rs` start programs, `src/secrets.rs` keeps codes and tokens.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| pubme | `index` | NIH API key, or 0 | Search, abstracts, trending articles, history and favourites. |
| simpread | `sr` | path of `simpread_config.json` | The file is only read. |
| bazinga-tools | `bazinga` | none | |
| plexus | `plexus` | none | Finds local web servers. Ending one asks, then checks port, program and start time again. |
| solana-explorer | `mainnet`, `testnet`, `devnet` | none | Public reads only. |
| hashnode | `new`, `my_stories`, `new_story`, `featured`, `best` | token, username | See "Services". |
| moji | `index` | none | |
| debank | `index` | DeBank access key (new setting) | Public addresses only. |
| bambu-lab | `bambulab-control`, `bambulab-print` | printers are added in the extension | See "Printer". |
| aleph | `remove`, `reverse`, `to-hebrew`, `to-latin` | none | |
| worktrees | `view`, `add` | folder of the repositories, git | Uncommitted changes need a second answer before `--force`. |

## Dropped

- crawldoc: the host of its API has no DNS entry any more, and the extension has no other source.
- switch-game-play-history: it signs in with the client id of Nintendo's own app, so it works only by imitating that
  app, and the host it reads the play history from has no DNS entry any more.

## Services

- hashnode: since 13 May 2026 the old API is replaced (https://hashnode.com/changelog/2026-05-13-graphql-api-paid-access).
  The new one has only the newest posts, so `featured` and `best` say that and lead to Hashnode's own feed. It may ask
  for a paid plan.
- debank: the open API is gone. The same calls are part of DeBank Cloud, which needs the user's own, paid key
  (https://docs.cloud.debank.com/en/readme/api-pro-reference/user).
- moji: the old search is gone; the call that the website uses now finds the same words.
- bazinga-tools: `tools.json` is gone; the same tools are read from the home page.
- solana-explorer: the token list has grown to 67 MB, so Jupiter's search is asked instead. Prices come from Jupiter
  too, not from CoinGecko.
- pubme: article pages refuse programs, so the abstract comes from NCBI's official XML. NCBI takes a key only as part
  of the address; it is never shown. Sci-Hub is left out completely.

## Printer

- A printer in the local network has a certificate of its own. It is accepted only for the address the user entered,
  and the form explains that. Bambu Cloud has to show a valid certificate.
- Pausing, resuming, stopping, heating and printing ask first and are sent once. Light and cooling do not ask.
- Uploads are checked for name, type and size (1 GB), ask before they replace a file, and are compared in size.
- The original fell back to FTP without encryption. This port does not, because it would send the access code readable.
- Access codes and cloud tokens are in the login keychain on macOS and in an encrypted file on Windows.

## Gaps

- bambu-lab was tested only against a printer made for the tests (MQTT and FTP over TLS), never a real one, and Bambu
  Cloud only against a stand-in. Left out: progress of an upload, colour pictures, sign-in with a phone number.
  macOS asks for access to the local network at the first connection; that was not seen here.
- plexus ends only the program that listens, not the programs it started. There are no icons of the websites. Servers
  inside WSL were never tried for real. On Windows the project folder comes from the command line.
- worktrees was tested with a stand-in for git. Locked worktrees are refused.
- debank and hashnode with a real key were not tried, because that needs an account.
- pubme does not show the figures of an article and brings at most 1000 results together.
- solana-explorer searches tokens only on the mainnet.
