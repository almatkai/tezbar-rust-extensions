# ai-services

Checked on Windows with unit tests and with protocol tests against a synthetic host and local
fake servers. No request was made with a real API key, and macOS is untested.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| raycast-gemini | `askAI`, `aiChat`, `askAboutScreen`, `askAboutSelectedScreen`, `askAboutSelectedText`, `summarize`, `explain`, `comment`, `friendly`, `professional`, `synonym`, `grammar`, `longer`, `shorter`, `translate`, `history`, `setDefaultModel` | Gemini API key | Streams answers and can stop them. The key travels only in the `x-goog-api-key` header. The model comes from `setDefaultModel` (first use: `gemini-3.5-flash-lite`), and each chat can use another one. |
| t3-chat | `ask-t3-chat` | None; T3 Chat may ask you to sign in | Opens the browser with the question filled in. |
| llm-stats | `llm-arenas`, `llm-benchmarks`, `llm-models` | None | Public data from llm-stats.com. Model and benchmark data is reused for 10 minutes. |
| supermemory | `add-memory`, `search-memories`, `search-projects` | Supermemory API key | Asks before it removes a memory. |
| prompt-builder | `index`, `export`, `import` | None | Works offline; templates stay on this computer. |

The default texts of Gemini's `prompt` preferences are new, short wordings. Preference names and
types are the same as before.

Limits: 100 history entries (about 2 MB); 50 chats with 200 messages each (about 3 MB); 500
prompt templates. The oldest history and chats are dropped first.

## Gaps

- Gemini: the manifest has no model preference, so the model is chosen with `setDefaultModel`.
- Gemini chat: an extension cannot empty Tezbar's search bar, so a sent message stays there.
  Sending the same text again opens a form for the next message.
- Gemini chat takes text only. A picture is not carried over with "Continue in Chat".
- `askAboutSelectedScreen` needs a Tezbar that offers region capture. Without it, Windows shows a
  message that points to `askAboutScreen`.
- T3 Chat: questions that make a link longer than 4096 characters are refused.
- LLM Stats: company logos and icons are not shown. The chat arena had no results when checked, so
  the first start opens the website arena.
- Prompt Builder: Tezbar's file picker cannot choose folders, so the export folder is typed.
- Templates, chats and history from the Raycast versions are not taken over.
