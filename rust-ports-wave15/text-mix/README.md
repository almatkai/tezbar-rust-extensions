# text-mix

Ten extensions for text, numbers, codes and test data.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| `create-barcode` | `create-barcode` | None. Optional save folder and PNG scale | EAN-13, ITF, Codabar, CODE39, CODE128. Saving never replaces a file |
| `qr-code-sharing` | `show-data` | None. Optional size | Shows the clipboard or typed text as large characters, a QR code and a CODE128 barcode |
| `vn-textify` | `vntelex-transform` | None. Optional skip words | Replaces the selected text |
| `redactcast` | `mask-clipboard`, `rehydrate-clipboard`, `force-sync-rules` | None. A team key only for team terms | The original data and the team terms are encrypted on Windows and kept in the login keychain on macOS |
| `fillerama` | `generate-filler`, `generate-headline` | None | The service answers over plain HTTP; its HTTPS certificate has expired. A request holds only the show |
| `number-formatter` | `format-number` | None. Optional locale and decimal detail | Rounds the typed decimal digits, without binary fractions |
| `private-subnet-generator` | `generate-private-ipv4-prefix`, `generate-private-ipv6-prefix` | None | Every free subnet is equally likely. The history can be switched off |
| `rut-generator` | `generate-rut` | None | Labelled as test data |
| `swiss-dummy-data` | `generate-ssn` | None | Labelled as test data. The history can be switched off |
| `obscurify-ai` | `show-models`, `refresh-models` | API key | Shows the last saved list when the service does not answer |

Shared code: `barcode.rs` (encoders), `picture.rs` (PNG drawing), `history.rs`, `secrets.rs`
(encrypted storage) and `shared.rs` (host calls, random numbers).

## Gaps

- `obscurify-ai`: Tezbar has no way for an extension to add models to its AI model picker. The
  commands show and refresh the list only. The service returns this list for a wrong key too, so
  the extension cannot tell whether the key works.
- `redactcast`: loading team terms was tested against a local server only. There was no team key.
- `qr-code-sharing`: the coloured view of single characters covers ASCII. Text with other letters
  is listed one character per line.
- `number-formatter`: "System Default" knows 13 locales. A system language outside them gets the
  closest one or English, and the view names the one it used.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
