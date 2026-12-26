# productivity-02

Nine extensions for AI services, reading aloud and notes, in native Rust. `raycast-bard-ai` was dropped, see below.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| groq | `aiChat`, `ask`, `coding`, `summarize`, `grammar`, `shorter`, `longer`, `improve`, `casual`, `synonyms`, `professional`, `custom`, `translate`, `taskBreakdown` | Groq API key | Answers appear while they are written and can be stopped. Conversations are kept on this computer. Without a selection the views offer the clipboard text. |
| openclaw | `chat`, `ask`, `clipboard`, `selected-text`, `status`, `control-center`, `local-gateway`, `open-webchat` | A running OpenClaw Gateway and one of the five connection modes | The first connection has to be approved on the Gateway; the view shows the command to copy. Browser sign-in to Cloudflare Access needs `cloudflared`. A restart and a session cleanup ask first. |
| read-ai | `read-selected-text-script`, `read-selected-text-audio-only`, `read-clipboard-image` | OpenAI API key | Writes a script about the text or picture and reads it aloud. The same command again stops it. |
| elevenlabs-tts | `speak-selected`, `speak-copied`, `stop-speaking` | ElevenLabs API key | Long texts are read in pieces. A failure after the command has ended comes as a notification. |
| tl-dr-ai-summary-tool | `index` | Zhipu API key | Paste a link, then ask about the article. |
| note-in-google-doc | `index` | An own Google OAuth client of the type "Desktop app", with the Google Docs and Google Drive APIs switched on | The client secret and the sign-in are kept encrypted. Opening the command creates nothing; the first note creates "Tezbar Notes". |
| parse | `index` | None | Shows the copied text word by word, from ten words on. |
| openai-speak | `index` | OpenAI API key | The same command again stops the reading. |
| chatgpt-search | `chatgpt-search` | None | Opens the question in the browser. |

Shared code: `src/task.rs` runs a request in the background and shows its answer, `src/talk.rs` keeps
conversations, `src/openai.rs` and `src/stream.rs` ask a chat completions service, `src/speech.rs` and
`src/player.rs` read aloud, `src/google.rs` signs in to Google, `src/gateway.rs` is the OpenClaw client,
`src/secrets.rs` keeps secrets, `src/kit.rs` has small helpers.

## Dropped: raycast-bard-ai

Bard no longer exists: on 25 December 2026 bard.google.com redirected to gemini.google.com. The extension's only
setting is the `__Secure-1PSID` login cookie of a Google account, for the unofficial package bard-ai 1.5.2, last
published in August 2023. `raycast-gemini`, already ported, does the same job with an API key.

## Different from the originals

- Models that no longer exist are replaced: in groq by the models it offers now (a saved Qwen 3.6 by Qwen 3.8), in read-ai by `gpt-6.1-terra`,
  `gpt-6.2-sol` and, for pictures, `gpt-6-luna`, in tl-dr-ai-summary-tool by `glm-4.7-flash`.
- OpenAI ends `tts-1` on 6 January 2027. When OpenAI no longer knows it, openai-speak and read-ai repeat the
  request with `gpt-audio-1.5`.
- note-in-google-doc has the additional setting `googleClientId`, because the original's client belongs to its author.

- tl-dr-ai-summary-tool gives up on a page it cannot parse within ten seconds. Endlessly nested tags would otherwise
  keep the computer busy for hours.

## What was checked

- Unit tests, and protocol tests for every command, on macOS and Windows. A local server or a small WebSocket Gateway
  stands in for each service, with a failure and the recovery from it.
- On Windows the sign-ins and the OpenClaw identity were encrypted for the real user of the build computer. On macOS
  a scrambled file stood in for the keychain.

## Gaps

- No real account, key or Gateway was used. The answers of Groq, OpenAI, ElevenLabs, Zhipu, Google and OpenClaw come
  from their documentation and the original extensions.
- No sound was heard. The tests write down what would be played; the real players (`PlaySoundW` on Windows, `afplay`
  on macOS) were never started.
- `gpt-audio-1.5` is a chat model and may not read a text word for word.
- read-ai offers only current models and has no temperature setting, because they do not take one. Subtitles are only
  in the script view.
- parse: Tezbar has no clipboard history for extensions, so the list holds only texts copied while the command was
  open. The highlighted letter is only roughly in place, and the progress bar is text.
- note-in-google-doc sees only documents that were created with it.
- openclaw accepts only certificates of public authorities, not a self-signed one.
