# Granola on Tezbar

Enter your own key as **Granola API Key** in Extension Settings. Tezbar keeps it with its other passwords. Reopen the command after changing the settings.

Granola personal API keys require a Business or Enterprise workspace. Create one under **Granola → Settings → Connectors → API keys**. Enable **Personal notes** for notes you own or that have been shared with you, and **Public notes** for notes available to your workspace. Enterprise settings can restrict those scopes and transcript access. Use a read-only key. [Granola API guide](https://docs.granola.ai/help-center/sharing/integrations/granola-api)

The command imports up to three pages of 20 accessible meetings with generated summaries, newest first. Use **Granola Created Before** with a UTC date in `YYYY-MM-DD` format to start the import before that date. Search Notes matches imported meeting titles, dates, folder names, and summary previews. Export lists filter by title and date. Search People uses attendee identities. Search Companies groups attendees by email domain and omits common personal email providers.

Open a meeting to preview its summary and read its transcript. Select up to six meetings to copy notes or transcripts as Markdown. Note export includes private notes if Granola returns them for the key. Transcript export follows the API’s transcript pages. If Granola denies access or a response, export, or pagination limit is reached, the command stops and reports the error before writing to the clipboard.

Set **Local Collection Path** to use a local JSON collection. An explicit local path takes precedence over the API key. [Local collection format](../README.md#local-granola-collection)

**Create Note** asks before opening the Granola desktop app, which can start recording. **Create Note from Transcript** previews and copies a local Markdown draft. Its **Open Granola Transcript Import Guide** action opens official instructions for importing the transcript into your chosen MCP client. The action opens the guide without attaching your draft. [Granola transcript import guide](https://docs.granola.ai/help-center/sharing/integrations/import-transcripts-with-mcp)

The public API client uses GET requests to `https://public-api.granola.ai/v1`. The worker disables redirects and proxies, keeps the key and imported data in memory during the session, and passes the bearer header to the HTTPS client over a pipe. Export writes meeting content to the clipboard when requested.

## Verification

[Apple Silicon production ZIP](verification/granola-aarch64-apple-darwin.zip) · [Trusted import manifest](verification/trusted-manifest.json) · [Beta.24 import receipt](verification/beta24-import.json) · [Synthetic HTTP protocol trace](verification/authenticated-fixture.jsonl)

The verifier runs locked, offline, serial Cargo commands on Apple Silicon, exercises authenticated requests against a synthetic loopback server, and imports the production ZIP into a disposable profile using the SHA-256-pinned published beta.24 executable. The production and installed workers also exercise the local collection, draft and desktop handoff through protocol 1. No Granola account is used.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 tests/verify_granola.py \
  /path/to/published/beta24/Tezbar.app/Contents/MacOS/tezbar \
  --cargo /path/to/1.98.1-aarch64-apple-darwin/bin/cargo
```
