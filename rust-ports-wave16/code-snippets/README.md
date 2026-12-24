# Lane `code-snippets`

Thirteen Raycast extensions as native Rust programs. All of them were written from scratch against
the protocol; only ids, command names, argument names and preference names and values are kept.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| `1loc` | `index` | GitHub token, marked required in the manifest; the snippets also load without one | One download of `phuocng/1loc` holds all snippets (313 on 2026-12-24). It is kept for a day; Refresh Snippets loads it again, and the saved copy stays usable when GitHub fails. |
| `array-this` | `index` | none | Remembers quote, separator, copy and bracket choices. Quotes and backslashes in values are escaped. |
| `bintools` | `index` | none | Binary, octal, decimal and hex in one calculation, with normal operator precedence and brackets. Fractions also show their IEEE 754 single and double fields. |
| `cidr` | `cidr-to-ip-range`, `ip-range-to-cidr` | none | IPv4 only, `/0` to `/32`. |
| `codeblocks` | `index` | none | Reads the selection, then the clipboard. Handles backtick and tilde fences of any length. |
| `commitlint` | `index` | none | Only the subject is required. |
| `conventional-commits` | `index`, `commit-message-structure` | none | The guide is our own text with a link to the specification. |
| `percentage-calculator` | `percentage-calculator` | two numbers as arguments | Accepts `12,5`, `1,234.5` and `15%`. |
| `regex-repl` | `create-and-test-regex` | none | JavaScript syntax through the `regress` engine. Each search runs in a child process that ends itself after 2 seconds, so an endless expression cannot block the extension. History holds 100 expressions, with pins. |
| `slugify` | `index`, `slugify` | none | Own letter table for Latin, Cyrillic, Greek, Armenian, Georgian and Arabic letters and currency signs. |
| `sql-format` | `formatClipboard`, `formatSelection`, `index`, `formatSelectionAndPreview` | none | Own formatter for the 20 dialects. It reads its result again and gives an error instead of SQL with other tokens. |
| `table-converter` | `universal-table-converter` | none | Markdown, CSV, JSON, HTML, tab-separated and aligned plain text. Converts while typing. |
| `typescript-mock-generator` | `index` | none | Sends the interfaces to `ts-faker.vercel.app`; the form says so. |

## Checked against live services on 2026-12-24

- GitHub: the snippet archive loaded without a token, 313 snippets.
- ts-faker: two rows for one interface were returned.

Everything else is tested with synthetic host effects and a local server. Nothing was tried by hand in the app.

## Gaps

- `1loc`: Tezbar asks for the token before the first start because the manifest marks it as required, although it is not needed.
- `typescript-mock-generator`: only interfaces work, not `type`. That is a limit of the service. It answers with an empty list for input it cannot read, so the message cannot name the faulty line.
- `sql-format`: the layout follows sql-formatter 15 in the common cases that were compared, but not everywhere. Short window definitions, `extract(... from ...)`, `grant` and `with (nolock)` stay on one line, `merge` is laid out by its parts, and the space before a function's bracket is left as it was. Bodies of procedures get only simple indentation. Multi-line comments keep their own indentation.
- `regex-repl`: without the `g` flag only the first match is shown, as in JavaScript. A search is limited to 200 KB of text and 10,000 matches; the preview shows the first 20 KB. In the form, matches are marked with « », because form text has no colors.
- `slugify`: characters outside the letter table are dropped: Chinese, emoji, and a few signs that the original spells out (old currencies such as the franc, Arabic vowel marks).
- `table-converter`: plain text without clear columns is split by a guess. Merged HTML cells are not expanded.
- Text input is limited to 300 KB (100 KB in `slugify`).
- Histories and settings of the Raycast originals are not imported.
