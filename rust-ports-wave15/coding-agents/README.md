# coding-agents

Ten native Rust extensions around coding agents and AI usage. Checked with
`python rust-ports-wave15/tools/verify.py coding-agents` on Windows: unit tests, protocol tests
against the real executables, lint, production build and import into Tezbar beta.35.

The protocol tests use a local fixture server and fake `hermes` and `backlog` programs. No real
account, coding tool, session or usage file was used. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `opencode` | Refresh Models | OpenCode Console API key | Checks the key and reports the paid models of the workspace |
| `opencodex-usage` | Provider Usage, Usage in Menu Bar, Usage Stats | A running opencodex proxy | The token of a proxy on this computer is found by itself and never sent to another host |
| `ai-usage-tracker` | Track AI Usage | None; numbers are typed in | Holidays come from date.nager.at; without it only weekdays count, and the screen says so |
| `commandcode-ai` | Ask Command Code AI, Refresh Models | API key, or a login by the `cmd` program | Streamed answers, saved conversations, OpenAI and Anthropic formats |
| `hermes-agent` | Ask, Chat, Clipboard, Selected Text, Status, Open Webchat | A Hermes API server; a token if it asks | Webchat starts `hermes dashboard --no-open` when it does not run yet |
| `cursor-agents` | Launch Agent, List Agents, Menu Bar Overview | API key of the account | Launch, follow-up and delete ask first; up to five PNG or JPEG images |
| `gomander` | Manage Command Groups, Manage Commands | The Gomander app running | Finds its port (9001 to 9100) and follows changes every second; Stop asks first |
| `ray-code` | Get Started | Workspace folder | See Gaps |
| `is-agentic` | Check Agent Readiness, View Report History | None | History stays on this computer, 25 entries |
| `backlog-md-manager` | List, Create, Search Tasks | Project folders and the `backlog` program | On Windows the npm launcher is bypassed, so texts of several lines arrive whole |

## Services

Public requests without credentials were answered by is-agentic.com, date.nager.at,
api.commandcode.ai (model list), api.cursor.com (401) and opencode.ai (401). None is gone.

## Gaps

- `opencode`, `commandcode-ai`: Tezbar cannot take model providers from an extension, so the models
  do not appear in Tezbar's own AI chat. Refresh Models reports and saves the list.
  `opencode` has nothing else to offer until that exists.
- `ray-code`: the original is a set of tools for Raycast AI Chat. Only the workspace check works, and
  the screen says so.
- `is-agentic`: the AI tools and the readiness widget of the original are missing.
- `backlog-md-manager`: the program cannot remove a priority, assignee or notes from a task. The form
  says so and keeps the old value.
- Menu bar items show text instead of drawn rings and have no alternate entries.
- Menu bar settings are saved in protected storage (DPAPI on Windows, Keychain on macOS). If that
  fails, the item has to be added again after a restart.
- Real answers of OpenCode, Command Code, Hermes, Cursor, OpenCodex, Gomander and the `backlog`
  program were not tried. The tests use the response shapes that the original sources expect.

## Shared kit

- The fixture routing drops the port of an address, so tests cannot tell two local servers apart.
- `web::Request` cannot stream; `src/stream.rs` has its own client with the same test routing.
- `web::Request` does not say whether a connection was refused or failed in another way.
