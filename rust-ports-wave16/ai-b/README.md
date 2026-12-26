# ai-b

Thirteen small AI and text extensions, in native Rust.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| ai-code-namer | `name-variable`, `name-function`, `name-class`, `name-constant`, `name-type`, `name-file`, `name-module`, `name-enum`, `name-folder` | An AI provider in Tezbar | The style is remembered for each command. Changing it rewrites the names without asking the model again. |
| ai-humanizer | `index` | Rephrasy API key | |
| ai-text-to-calendar | `ai-text-to-calendar` | OpenAI key, or the address, key and model of a compatible service | Opens a filled-in Google Calendar event and copies its link. Nothing is saved until the user presses Save there. |
| citation-generator | `generate-citation` | None | MLA. The page details come from formatically.com and can be wrong, which the result says. Dates in the future are dropped. |
| commit-message-generator | `generate-random-commit-message` | None | From whatthecommit.com. Without a connection it copies one of twelve built-in lines and says so. |
| cursor-costs | `cursor-costs-list`, `cursor-costs-menu` | The `WorkosCursorSessionToken` cookie from cursor.com | The tray keeps its own copy of the token, encrypted on Windows and in the login keychain on macOS. "Remove from Tray" deletes it. After a change of settings, run the menu command again. |
| explain-command | `explain-command` | OpenAI key | |
| fix-language | `switch-selected-language`, `switch-clipboard-language`, `fix-language` | None | Thai Kedmanee and US keyboards. |
| grammaring | `fix-fact-text`, `fix-fact-text-input` | OpenAI key | A failed or incomplete answer never replaces the text. |
| kagi-fastgpt | `ask` | Kagi API key with credit | |
| mem0 | `add-memories`, `get-memories`, `search-memories` | Mem0 API key | A text is sent only on "Add to Mem0". The list loads 50 memories at a time, 400 at most. |
| openrouter-quick-actions | `summarize`, `proofread`, `proofread-no-ui`, `custom`, `execute` | OpenRouter key | Answers appear while they are written and can be stopped. Without a selection the views offer the clipboard text. |
| tokenizer | `tokenizeSelected`, `tokenizeClipboard` | None | Downloads the public token list of an encoding (1 to 4 MB) at first use and keeps it. |

Shared code: `src/task.rs` runs a request in the background and shows its answer, `src/openai.rs` asks a chat
completions service, `src/kit.rs` has small helpers, `src/secrets.rs` keeps the tray's token.

## Different from the originals

- explain-command, grammaring and ai-text-to-calendar use `gpt-6-luna`; grammaring also offers `gpt-6.1-terra`. The
  models of the originals are switched off or end on 14 January 2027. A choice saved earlier still works: a model that
  is gone is replaced by its successor, and `gpt-4o`, `gpt-4.1` and their mini versions are used until OpenAI no longer
  knows them, then the request is repeated once with `gpt-6-luna`. The view shows the model that answered. Another
  service than OpenAI always gets the model from the settings. Source: https://developers.openai.com/api/docs/deprecations
- openrouter-quick-actions starts with `google/gemini-3.5-flash-lite`, because OpenRouter no longer has
  `google/gemini-2.5-flash`. The old default is replaced where it was saved.
- mem0 uses version 3 of the API, the current one, and waits until the memories of a text are ready.
- openrouter-quick-actions writes costs in dollars. The original says "cents" for amounts that are dollars.

## What was checked

- Unit tests, and protocol tests with a local server for every command, including a failure and the
  recovery from it for every service.
- tokenizer against OpenAI's own tiktoken with the real token lists: 64 texts in each of the three encodings,
  192 equal counts. This was run by hand and is not part of the tests.
- Public requests without an account, on 24 December 2026: formatically.com, whatthecommit.com and the token lists
  answered. Rephrasy, Kagi, Mem0 and Cursor answered with their own errors for a missing key, so they
  exist, but nothing more is known from that.

## Gaps

- No real key was used. The answers of Rephrasy, Kagi, Mem0, OpenRouter, OpenAI and Cursor come from their
  documentation and the original extensions.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account. No view was looked at in the app on Windows either.
- Windows shows no text beside a tray icon. The first line of the menu and the tooltip repeat it.
- The Cursor menu has details for the eight most expensive models and shows twenty, because Tezbar limits a
  menu to 128 items. The list shows up to 100.
- ai-code-namer uses the model from Tezbar's AI settings. The original asks for GPT-4o mini.
