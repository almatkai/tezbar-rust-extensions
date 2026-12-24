# Prompt tools for Tezbar beta.24

Four standalone Windows x64 Rust executables implement protocol 1. The source manifests retain the Store command IDs and modes. The original Store UUIDs, source commits, command inventories and upstream manifest SHA-256 hashes are in [source-pins.json](source-pins.json). Claude Usage’s Store entry is macOS-only. The native aggregate viewer has no macOS dependency and declares both Tezbar platforms.

| Store extension | Native executable | Launcher commands |
| --- | --- | --- |
| Claude Usage (ccusage) | `ccusage.exe` | 3, including one menu-bar and one no-view command |
| Perplexity API | `perplexity-api.exe` | 15 views |
| PromptLab | `promptlab.exe` | 7, including one menu-bar command |
| Summarize YouTube Videos with AI | `summarize-youtube-video-with-ai.exe` | 5 views |

## Claude Usage

Open Claude Usage and choose **Import Usage Report**. Paste a ccusage aggregate JSON export containing `daily`, `monthly` or `sessions` arrays. Import replaces the provided report types and retains the other types. The port stores aggregate metrics, time periods, model labels and supplied session labels. Use opaque session labels if the export contains paths or other identifying information. The Today, This Week, This Month, Sessions, Costs and Models sections use those local reports. The menu bar reads the same store and the no-view command displays the configured aggregate statistic as its result message. [ccusage daily reports](https://ccusage.com/guide/daily-reports)

Set **Claude Code Projects Folder** to an absolute path to collect usage directly from that folder. The Rust port reads token counters and available reported costs from assistant JSONL records, deduplicates streamed snapshots, and calculates daily, monthly, session, and model totals. The scan uses the local time zone. Conversation content and local scan results stay out of extension storage. Cost totals are unavailable when any contributing record lacks a cost. The scan is read-only, bounded, and anchored to the configured directory. OAuth-backed plan limits, calculated pricing and current-block analysis remain outside the port. The no-view statistic uses the result message. [Claude Code log locations](https://ccusage.com/guide/claude/)

The revised package imported through beta.24 on Windows and Apple Silicon. `python -B tests/usage_scope.py <binary-directory>` exercises a concurrent directory swap with synthetic logs. The test creates temporary files and needs directory symlink support. [Windows receipt](beta24-windows-import.json) · [Apple Silicon receipt](beta24-macos-import.json)

## Perplexity API

Set a user-owned key in the extension’s masked **API Key** preference. Use the form to enter or explicitly bring in selected text, review what will be sent, and submit. **Ask**, **Chat** and **Coding Assistant** support follow-up turns in the active session. The text commands use command-specific instructions and model overrides. Responses include HTTPS source actions and the reported API cost when available. Presets may search the web using the supplied context. The port uses Perplexity’s fixed Agent API origin and rejects redirects. [Perplexity Agent API](https://docs.perplexity.ai/api-reference/agent-post)

The port provides completed responses, bounded session context and no persistent conversation collection. Streaming, named chats, search filters and registration of the pinned AI tools remain gaps.

## PromptLab

Create, edit, favorite, remove, import and export text templates using the native forms and command list. Import accepts a command, a JSON array or the upstream name-keyed export with either objects or serialized command strings. Review template text before running it. Templates can interpolate `{{input}}` and `{{selectedText}}` from the reviewed fields. The menu lists shortcuts and favorites. Model management supports Tezbar’s configured Action provider and loopback Ollama configurations. Chat retains bounded context within the current session. [Pinned PromptLab source](https://github.com/raycast/extensions/tree/eb711e05870440e012d06bfeb43fea8c0319b9c4/extensions/promptlab/)

Discovery lists local starter templates. Community Store networking and publishing, arbitrary endpoint/authentication schemas, executable scripts, autonomous features, file and media processing, additional contextual placeholders, and persistent chat and run history remain gaps.

## Summarize YouTube Videos with AI

Enter a YouTube URL or ID, then paste a transcript or choose **Fetch Public Captions**. The explicit caption action uses only the public watch page and its timed-text endpoint. YouTube may withhold captions or change those endpoints. Pasted text remains available in that case. The summary action sends the reviewed transcript to Tezbar’s configured Action provider, Anthropic with a user-owned masked command preference, or local Ollama. Follow-up questions reuse the transcript in the active session. **Save summary to local history** is opt-in. It saves the summary, video identity and provider label. Transcript and follow-up data remain session-local. [Anthropic Messages API](https://platform.claude.com/docs/en/api/messages/create) · [Ollama Chat API](https://docs.ollama.com/api/chat)

The direct OpenAI command preserves its launcher entry and displays an unavailable state. The OpenAI Platform API key skill requires a credential decision before direct API work. This fixture-only task proceeded with the three independent routes. The pinned video-question AI tool and migration of upstream history remain gaps.

## Verification

Run from this directory. The test harness starts the actual worker binaries and exchanges beta.24 protocol frames. Reverse host calls are answered by deterministic test fixtures. The separate production smoke keeps network activity on loopback Ollama, with cloud command submissions exercised only through missing-key checks or the simulated host AI capability. Windows desktop import, macOS execution, and live service responses are outside this verification.

```powershell
$env:CARGO_INCREMENTAL = '0'
$env:RUSTFLAGS = '-C debuginfo=0 -C link-arg=/DEBUG:NONE'
cargo test --offline --locked -j1 --features fixture-network
cargo build --offline --locked -j1 --bins --features fixture-network
python tests/protocol.py target/debug
cargo build --offline --locked -j1 --bins
python tests/protocol.py target/debug --production-smoke
```

Retained upstream references and icons use the notice in [licenses/RAYCAST-LICENSE](licenses/RAYCAST-LICENSE).

