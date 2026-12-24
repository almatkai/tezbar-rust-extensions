# text-tools

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| toolbox | `index` | None | 42 tools for case, conversion, dates, formatting, encoding, random numbers and counting. Each runs on typed text; all but Random Number also run on the clipboard. Invalid input shows an error and leaves the clipboard alone. |
| markdown-to-plain-text | `index` | None | Pastes the clipboard without Markdown marks. Lists, table rows and code keep their lines. Raw HTML stays as text. |
| silent-mention | `index`, `copy-zero-width-space` | None | Adds an invisible word joiner (U+2060) after `@`, `#` and `.` in the argument, which is copied, or in the selected text, which is replaced. |
| spell | `index` | Internet access; no key | Searches the public Datamuse API in English or Spanish. The last 200 answers are saved and reused until Clear Saved Words. |
| discord-timestamps | `timestamp` | None | Nine formats for the current time, a chosen date, or a Discord ID on the clipboard. |

Text for ToolBox and Markdown to Plain Text is limited to 4 MB.

## Gaps

- **Large results:** ToolBox does not show a result above 700 KB. Copy Result still copies all of it.
- **YAML:** a file with several documents, a custom tag, infinity or NaN is refused, because JSON
  cannot hold it. Aliases that expand to more than about 2 MB are refused too.
- **JS Object to JSON** reads plain values only. Code and template strings are refused.
- **SQL:** one general layout for all dialects; there is no dialect setting.
- **Dates:** ToolBox and Discord Timestamps read a fixed set of spellings, such as
  `2001-05-22 11:22:00`, `05/22/2001` and `May 22, 2001 11:22 AM`. Phrases such as "tomorrow" are
  refused.
- **JWT Decode** does not check the signature. The tool says so.
- **Discord previews** use a US English layout. Discord shows each reader their own.
- **macOS:** the manifests list macOS and the code has no Windows-only parts, but it was not built
  or run on macOS.
- **Real app:** tests use the protocol harness with a synthetic clipboard and selection and a local
  web server. The screens were not checked by eye, and pasting into another app was not tried.
