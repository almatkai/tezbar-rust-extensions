# self-hosted-ops

Clients for servers the user runs, plus Shelve and PicGo. Verified on Windows with
`tools/verify.py self-hosted-ops`; macOS has not been compiled or run.

| Extension | Commands | Setup needed | Notes |
|---|---|---|---|
| coolify | servers, resources, menu-bar-deployments, search-deployments, teams, projects, private-keys | Address, API token | Private keys and variable values stay hidden until asked for. The menu bar item refreshes every 15 minutes. |
| gotify | messages | Address, client token | New messages are fetched every 10 seconds while the list is open. |
| changedetection-io | list-watches | Address, API key | Details show the latest snapshot, and the screenshot up to 1 MB. |
| litellm | menu-bar-usage, usage | Address, virtual key | Last figures stay visible, marked as saved, when the proxy does not answer. |
| tududi | all-tasks, create-task, create-note, all-notes, today-tasks | Address, API token | The address may be that of the site or of its API. |
| shelve | encrypt, decrypt | None | Uses vault.shelve.cloud. Creating a link asks first. |
| grist | search-organizations | API key | Organizations, workspaces, documents, tables, then the first 500 records. |
| archisteamfarm | dashboard, copy-2fa | Address; IPC password if ASF has one | 2FA codes go to the clipboard and are never shown. |
| sendportal | subscribers, templates | Address, API key | Search covers the loaded pages; "Look Further" loads more. |
| picgo | upload-images, plugin-search, plugin-management, uploader-management | Node.js 20+, PicGo-Core 2+ | Runs the installed PicGo-Core through Node.js and can install version 2 for itself. Secrets are never sent to the views. |

What was checked against the real thing:

- `vault.shelve.cloud` and the npm search answered with the expected shape.
- The PicGo bridge listed, saved, renamed, copied and removed configs with the real picgo 2.0.2 in a
  temporary home, and reported a failed upload.

Everything else ran against local fixtures.

## Gaps

- Gotify uses polling instead of the live message stream.
- The LiteLLM desktop widgets are not ported. They are not commands.
- A PicGo upload to a real image host and plugin changes through the real PicGo were not tried; the tests use a stand-in package.
- Installing PicGo-Core stops after 270 seconds, just below the limit of a command. On this computer, busy
  with other builds, npm needed 304 seconds. On such a machine, run `npm install -g picgo` in a terminal instead.
- macOS has no silent way to encrypt the token of the menu bar items, so after a restart of Tezbar the
  Coolify and LiteLLM items ask to run their command once.
