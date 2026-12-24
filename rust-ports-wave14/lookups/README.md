# lookups

Ten Raycast Store extensions that look something up, ported to Rust. Check them with
`python rust-ports-wave14/tools/verify.py lookups`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `bible` | `bibleSearch` | none | Reads the pages of BibleGateway. The list of translations comes from the site and is kept for a month. Opened without arguments, it uses selected text, but only when the text can be a reference. |
| `the-noble-quran` | `quran`, `favorite` | choose an edition | Al Quran Cloud. Surahs that were read stay on disk. Rows come in pages of 100. |
| `viacep` | `find-address`, `find-cep` | none | ViaCEP. The Apple Maps action exists only on macOS. |
| `cnpj-lookup` | `find-cnpj-information` | none | ReceitaWS, which allows only a few lookups a minute. |
| `rdw-kentekencheck` | `index` | none | RDW open data, first 25 matches. Dashes in a plate are ignored. |
| `have-i-been-pwned` | `breached-account`, `pwned-password`, `history` | API key for email addresses only | Of a password only the first five characters of its SHA-1 hash are sent. The history keeps 50 lookups. |
| `ipinfo` | `my-ip`, `ip-info`, `history` | ipinfo.io token | A full lookup asks a second ipinfo.io address for the country name. The history keeps 200 lookups. |
| `isdown` | `search` | none | IsDown public API. |
| `duden` | `search-duden-de` | none | Reads the pages of duden.de, first 12 matches. A single match shows its details beside the list. |
| `number-research` | `discover-number`, `view-stats` | none | The site counts every check, so a number is sent only when the user asks. |

`src/html.rs` is a small HTML reader for the two sites without an API. `src/shared.rs` holds
the common screens. The lane adds one crate, `sha1`.

## Gaps

- `bible`: "Show in Large Type" opens the passage in headings inside Tezbar, not across the whole
  screen as the original does on macOS.
- `number-research`: a running check has no Cancel action. It ends after 12 seconds at most. The
  original's home-screen widget is not a command and is not ported.
- `bible` and `duden` depend on the layout of web pages. When it changes, they say that they
  cannot read the page.

## Not checked against the real service

- `have-i-been-pwned`, `breached-account`: needs a paid key. Tested with the local server, using
  the shape of the public `breach/Adobe` answer.
- `ipinfo`: successful answers need a token. The real service was asked with a wrong token, and
  the full answer's shape was taken from a request without one.
- `number-research`, `discover-number`: a real check would change the site's public counter.
- macOS: nothing was compiled or run there.

The other commands that use a network were also run once against the real services on 24 December 2026.
