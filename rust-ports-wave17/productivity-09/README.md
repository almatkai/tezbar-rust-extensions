# productivity-09

Eleven Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py productivity-09`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `ray-boop` | `boop-scripts` | None | 100 text scripts, all written in Rust. No script runs the text as code. |
| `excel-formula-beautifier` | `excel-beautifier-clipboard`, `excel-beautifier-form` | None | |
| `u301-url-shortener` | `shorten-url-from-clipboard`, `shorten-selected-text`, `index` | None; an access token is optional | The token travels in a header, never in the address. |
| `evaluate-math-expression` | `evaluate-math-expression` | None | Has its own parser. Length, nesting and size of numbers are limited. |
| `smart-reply` | `generate-reply` | OpenAI API key | Uses the current small model of OpenAI, `gpt-6-luna`. |
| `figlet` | `copy-figlet`, `paste-figlet` | None | A font is downloaded from the original's repository when it is first used, and then kept. |
| `intention-clarifier` | `clarify-intention`, `select-moods` | None | |
| `markdown-slides` | `preview-markdown-slides`, `select-markdown-presentation`, `create-markdown-presentation`, `generate-markdown-slides` | None; generating needs the AI of Tezbar | Replacing a file and moving one to the trash ask first. |
| `nowledge-mem` | `search-memories`, `add-memory`, `working-memory`, `edit-working-memory` | Nowledge Mem, on this computer or a server | Saving a memory asks first and is sent once. |
| `savvycal` | `listSchedulingLinks` | SavvyCal access token | Turning a link on or off asks first and is sent once. |
| `open-latest-url-from-clipboard` | `open-latest-url-from-clipboard`, `open-selected-url` | None | Opens only `http` and `https` addresses. |

Nothing was dropped, and all eleven run on macOS and Windows.

## How it was tested

- The original scripts, fonts and formula library were run in Node on the same texts, among them empty
  text, Cyrillic and emoji. `tests/*.json` holds their results, and the unit tests compare the port with
  them. Where the port corrects the original, the file holds the corrected result.
- The protocol tests use temporary folders and a small local server in place of u301, OpenAI, SavvyCal,
  Nowledge Mem and GitHub.

## Slides in a browser

"Open in Browser" writes an HTML file next to the slides. The text of the slides is escaped, so HTML and
scripts in it appear as text. The page also carries a content security policy that allows no scripts.

## Gaps

**Never tried for real:** u301, OpenAI, SavvyCal, Nowledge Mem and the AI of Tezbar. The made-up answers
in the tests follow what the originals read.

- **`ray-boop`**
  - "Eval JavaScript" is left out, because it runs the text as code.
  - "JS Object to JSON" and "JS to PHP" read literals only, not expressions.
  - The input is the text that was there when the list opened. It can have up to 256 KB. Above 32 KB
    there is no preview.
  - Scripts that only count show the number and copy nothing.
  - The scripts that change the case of names only know Latin letters, as in the original.
- **`figlet`**: a font needs the internet once. Letters that a font lacks are left out.
- **`markdown-slides`**: of the Marp settings, only theme and page numbers have an effect. The themes
  have their own look.
- **`nowledge-mem`**: pictures in memories are not loaded. A key that Nowledge Mem saved on this computer
  is only sent to the server it belongs to.
- **`u301-url-shortener`**: shortens at most 50 addresses from the clipboard at once.
- **`open-latest-url-from-clipboard`**: reads only the newest entry of the clipboard.
- **`evaluate-math-expression`**: has no variables such as `x = 2`. The original has none either.

## Where the results differ from the original

These are corrections of mistakes in the originals.

- **`ray-boop`**
  - "JSON to YAML", "YAML to JSON" and "Time to Seconds" always failed and now work.
  - "To Unicode", "From Unicode", the URL entities, "HTML Encode (All)", "ASCII to Hex" and "Hex to ASCII"
    handle Cyrillic and emoji.
  - Colors that are none give an error instead of `NaN`.
  - Tables may have short rows, and large whole numbers in JSON keep all digits.
  - The geometry scripts also read negative numbers and both byte orders.
- **`excel-formula-beautifier`**: separators and brackets inside texts, sheet names, lists and table
  references stay as they are. Empty parameters are kept.
- **`markdown-slides`**: lines of dashes inside code do not start a new slide, and file names keep letters
  of every alphabet.
