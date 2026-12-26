# ai-services-b

Ten extensions for AI services, in native Rust.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| openrouter-manager | `show-credits`, `show-api-keys`, `create-api-key`, `update-api-key` | A management key. An ordinary API key cannot manage keys. | Deleting and disabling a key ask first. A new key goes to the clipboard and is never shown or saved; it can be copied again until the window closes. |
| models-dev | `search-models`, `search-providers` | None | The catalog (about 7 MB) is saved in the data folder and used for an hour. When models.dev cannot be reached, the saved one is shown with its date. Deprecated models appear only in the list of their provider. |
| ai-stats | `view` | None. An own Supabase address and key are possible. | Search, a list per creator, eight leaderboards, up to ten pinned models. |
| kimi-for-coding | `kimi-for-coding-usage` | The key of a Kimi for Coding plan | Weekly quota, short-term limits, reset times. |
| botpress | `list-bots` | Personal access token and workspace ID | Opens bots in Studio or the dashboard. |
| chatbase | `search-agents` | API key | Agents, their conversations (up to 200) and messages. |
| minimax-ai | `ask-ai`, `ai-chat` | API key and the region of the account | Answers arrive while they are written and can be stopped. A quick question can continue as a chat. |
| cloudflare-ai | `query-cloudflare-ai`, `conversations` | Account ID and an API token with the Workers AI permission | Follow-up questions are typed in the search bar. Saved conversations open without an account. |
| manus | `list-tasks` | API key | Search and status filter run on the server. |
| manus-manager | `recent-tasks`, `create-task` | API key | Deleting a task asks first. The last agent and mode are remembered. |

`src/talk.rs` holds the background answers and saved conversations that MiniMax and Cloudflare share.
At most 50 conversations, 200 questions in each, and about 3 MB are kept; pinned ones are removed last.
`src/manus_api.rs` is shared by both Manus extensions, `src/kit.rs` by all.

## What was checked

- Unit tests, and protocol tests with a local server for every command, including a failure and the
  recovery from it for every service.
- Real requests without an account: models.dev and the AI Stats table were read and searched with the
  extension itself. The other seven services answered requests without a key with their own "not
  authorized" errors, so they exist, but nothing more is known from that.

## Gaps

- No real key was used. The answers of OpenRouter, Kimi, Botpress, Chatbase, MiniMax, Cloudflare and Manus
  come from their documentation and the original extensions.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account. No view was looked at in the app on Windows either.
- Manus: the extensions use version 1 of the API, as the originals do. It still answers, but the current
  documentation describes only version 2.
- manus-manager sends the mode as `taskMode`. The original sends `mode`, which the API ignores.
- Cloudflare: starts with `@cf/zai-org/glm-4.7-flash`, and offers only models of the current catalog. The settings and
  conversations of version 0.1.0 can name models that Cloudflare ended, such as Llama 3.1 8B; the new default
  answers in their place.
- Cloudflare: answers appear when they are complete, not word by word. No length is requested, so the
  default limit of each model applies and can cut long answers.
- The app cannot empty the search bar from an extension. After sending, the text stays there; it is not
  sent again until it changes, and Enter then opens a form for a longer message.
- MiniMax: the thoughts of a model (`<think>`) are removed, not shown.
- The Raycast AI tools of the originals are not included.
