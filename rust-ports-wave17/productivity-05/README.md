# productivity-05

Five AI, prompt, text and developer extensions, in native Rust. All run on Windows and macOS.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| grok-ai | `ask`, `history`, `model` | xAI API key; `history` and `model` also open without one | The models come from xAI once an hour. |
| prompts-chat | `search-prompts`, `browse-prompts`, `random-prompt`, `download-prompts`, `browse-categories` | One download of about 25 MB, offered by every command | Afterwards it works offline. An own site can be set, also with `http`. |
| zsh-aliases | `manage-aliases` | None | Reads `~/.zshrc`, `~/.zsh_aliases` and `~/.aliases`. Changes one line and leaves all others as they are. |
| text-format-improver | `text-format` | None | Replaces the selected text. |
| lodash | `index` | None | Loads the documentation of Lodash 4.18.1 once and keeps it. |

Shared code: `src/kit.rs`, `src/task.rs` (background work) and `src/stream.rs` (answers piece by piece) come from
`productivity-04`. `src/speech.rs` reads text aloud with the voice of the system.

## Dropped

- **chatgo** works only through www.chatgo.pro. On 25 December 2026 ports 80 and 443 did not answer from here or
  from 11 check-host.net locations in 10 countries. The last archived page is from 23 January 2025.

## Different from the originals

- grok-ai: xAI retired the Grok 2 and 3 models. The default is `grok-4.3`, to which xAI sends requests for Grok 3.
  `history` also shows saved answers and conversations; the original saves them but has no list of them.
  An export holds the default model and the user's own ones, not all models of xAI.
- prompts-chat: `prompts.json` now has only the first 500 characters of a prompt, so the port asks for the full texts.
  Phind ended on 16 January 2026 and is left out. A prompt that is too long for an address is copied, and the service's page opens.
- zsh-aliases: lines that hold more than one alias, span several lines or use `$(…)` are shown but cannot be changed.
- text-format-improver: web addresses and code in backticks are never changed.

## What was checked

- Unit tests on both systems, and protocol tests with a local server for every command. grok-ai, prompts-chat and lodash
  each have a failure and the recovery from it. zsh-aliases ran on files in a temporary home folder, on macOS also through a link.
- A library of 4,000 prompts and more than 20 MB.
- The real answers of prompts.chat, the Lodash document, the prompt table for Grok models and xAI's public documentation,
  read once to learn their form.

## Gaps

- **grok-ai was never used with a real key**, and reading aloud was never heard. Try both once on each system.
  No view of this lane was looked at in the app.
- prompts-chat: which service still fills in a prompt from its address was not tried. You.com now asks for a sign-in first.
  Lists show at most 500 prompts; the search looks through all.
- zsh-aliases: files that `.zshrc` loads from elsewhere are not searched. A change applies to new terminal windows.
- lodash stays at version 4.18.1 until the port is updated.
- The Raycast AI tools of zsh-aliases are not ported.
