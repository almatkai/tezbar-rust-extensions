# dev-text

Ten Rust ports for text, shell and JSON work. Verify with
`python rust-ports-wave14/tools/verify.py dev-text`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| String Formatter | `format-string` | none | Live preview while typing |
| Trimmy | `trim`, `trim-and-paste`, `preview-trim` | none | Takes the selection, then a Finder item (macOS), then the clipboard |
| Clean Agent Text | `clean` | none | Works on the clipboard |
| Bash Commands | `search-bash-commands` | none | Reads the command list from the public `raycast/extensions` repository and keeps it for 7 days |
| Choose a License | `index` | none | GitHub's license API, answers kept for 30 days |
| Bit Parser | `parse-bit` | none | 8 to 64 bits, with optional bit names |
| Easy Variable | `named` | none for Youdao; a key for OpenAI, Deepseek, GLM and Tencent | Google and OpenAI can use the HTTP proxy setting |
| Better JSON | `better-json` | none | Keeps the original digits of numbers; input up to 4 MB |
| URL Designer | `create-prompt` | none | The list is saved |
| Composerize | `docker-to-compose`, `compose-to-docker` | none | Own converter; it runs nothing. Input up to 256 KB |

`src/shared.rs` holds the host helpers, `src/tree.rs` the ordered JSON and YAML tree.

## Checked against the live services

GitHub licenses, the command list and Youdao answered through the built extensions on 2026-12-24.

## Gaps

- **Easy Variable, Google:** Google refused requests from the development machine (a "sorry" redirect and
  status 429), so its answers are tested only with the fixture server.
- **Easy Variable, key services:** OpenAI, Deepseek, GLM and Tencent were tested only with the fixture server.
  The Tencent signature is recomputed in the protocol test.
- **Easy Variable:** the original's text shortcuts for choosing a format are missing. The five formats are a list instead.
  "Raycast AI" uses Tezbar's own AI.
- **Easy Variable, models:** the models of the original are switched off. OpenAI uses `gpt-6-luna`, Deepseek
  `deepseek-flash` and GLM the free `glm-4.7-flash`. A saved OpenAI model that is gone or ends on 14 January 2027 is
  replaced by its successor; a service at another base URL gets the name as it is typed.
- **Better JSON:** half of a surrogate pair (`\ud83d` alone) becomes U+FFFD. Nesting is limited to 200 levels, and
  text over 400 KB cannot be edited in the form.
- **Search text:** the app keeps the text in its search field when Better JSON opens a level or URL Designer
  adds a pattern. The extensions ignore that text until it changes.
- **Composerize:** options without a counterpart are not converted. Docker to Compose names them in a comment at the
  top of the file; Compose to Docker lists them below the commands. Named networks and volumes are marked `external`, so
  they must exist. Several YAML documents in one text are refused.
- **Trimmy:** the Finder item is only read on macOS, and that path has not been run yet.
