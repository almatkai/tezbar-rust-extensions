# productivity-01

Eight AI, dictation and text extensions, in native Rust. All run on Windows and macOS.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| browser-ai | `content`, `ask`, `inspect`, `youtube`, `custom` | A key of OpenRouter, Groq or Perplexity (`content` only copies) | Reads the address of the front browser tab and loads the page itself. When there is no tab, a form asks for the address. |
| claude | `ask`, `saved`, `history`, `conversation`, `model` | Anthropic API key with credit | The lists also work without a key. An answer that is cut short by closing the command is kept as "Incomplete". |
| markdown-to-rich-text | `index` | None | Raw HTML in the text stays visible text. Links other than web and mail addresses lose their target. |
| openai-gpt | `ai` | OpenAI key, or the address and key of a compatible server | |
| prompt-stash | `index`, `export-prompts`, `import-prompts` | None | Reads and writes the file format of the original. |
| texts | `whatsapp`, `telegram`, `mail` | None | Only opens a chat or a mail window. Nothing is sent. |
| unitex | `index` | None | Converts while you type. |
| whisper-dictation | `dictate-simple`, `dictate`, `dictate-with-prompt`, `download-model`, `dictation-history`, `configure-ai` | SoX and whisper.cpp (`whisper-cli`), then one downloaded model | A recording is at most 30 minutes long. It is deleted from the disk as soon as it is text. |

Shared code: `src/task.rs` runs a request in the background and shows its answer, `src/stream.rs` reads answers
piece by piece, `src/compat.rs` asks a chat completions service, `src/kit.rs` has small helpers. `src/tab.rs` (wave 15)
finds the browser tab and `src/html.rs` (wave 14) turns HTML into Markdown.

## Dropped

- **raycast-ai-custom-providers** only edits `~/.config/raycast/ai/providers.yaml` (`src/utils/yaml-handler.ts`, line 7),
  a file that only Raycast AI reads.

## Different from the originals

- openai-gpt: OpenAI switched off every model of the original in 2026. The form offers `gpt-6-luna`,
  `gpt-6.1-terra`, `gpt-6.2-sol` and `gpt-6.3-astra`, and a field for any other model ID. Models from GPT-5 on ignore temperature, top P and the penalties, which the form says.
  Source: https://developers.openai.com/api/docs/deprecations
- claude: the list of models comes from the account. Claude 4.7 and later refuse a temperature, so it is sent only to
  older models. The default model may write 16,000 tokens, because its thinking counts. A saved model that Anthropic
  has retired is replaced by the successor Anthropic names.
- browser-ai: OpenRouter no longer has the default model of the original. The default is `google/gemma-4-31b-it:free`,
  and the result shows the name of the model.
- browser-ai: `youtube` gets the captions the way YouTube's Android app does, because the captions of the web page
  come back empty outside a browser.
- whisper-dictation: "Raycast AI" uses the AI of Tezbar with the model from its settings.
- whisper-dictation: while the program paths are the preset Mac paths, the usual program folders are searched as well.

## What was checked

- Unit tests, and protocol tests with a local server for every command, with a failure and the recovery from it for
  every service. SoX, whisper-cli, the browser tab and the Downloads folder were stand-ins.
- Public requests without an account, on 25 December 2026: OpenRouter's list of models, YouTube's captions for one video,
  and the address of one Whisper model at Hugging Face.

## Gaps

- **whisper-dictation was never used with a microphone, the real SoX or the real whisper-cli.** Their arguments follow
  their documentation. Try it once on each system before publishing.
- No real key was used. The answers of Anthropic, OpenAI, OpenRouter, Groq, Perplexity and Ollama come from their documentation.
- No view was looked at in the app, and nothing was tried on macOS.
- browser-ai loads a page without the user's sign-in, so it cannot read pages behind a login or pages that fill
  themselves only in a browser. The original reads the page inside the browser.
- YouTube can change the way to its captions at any time, because it is not documented.
- whisper-dictation cannot create standalone commands for prompts: these are Raycast script commands. The settings
  `scriptCommandsPath` and `aiModel` are left out, because they would have no effect.
- texts: the compose addresses of the web mail services come from the original. They were not tried with an account.
