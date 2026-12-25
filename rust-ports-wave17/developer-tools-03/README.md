# developer-tools-03

Seven tools for developers, for Windows and macOS. Built and tested on both systems.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Sourcegraph | `searchInstance`, `searchDotCom`, `searchHistoryInstance`, `searchHistoryDotCom`, `deepSearchInstance`, `deepSearchConversationsInstance`, `manageBatchChangesInstance`, `notificationsInstance`, `notificationsMenuBarInstance` | The address of a server and an access token. Public search and both histories need no token | Shows up to 100 results of a search. Merging, publishing or retrying a changeset, deleting a conversation and clearing the history ask first. The menu is brought up to date every 5 minutes. |
| Code Stash | `index` | None | Up to 500 snippets of up to 256 KB. Exports a ZIP file to Downloads and never replaces an older one. |
| Snippet Surfer | `search-snippets` | A folder with `.md`, `.txt` or `.yaml` files | Reads up to 5000 files of up to 512 KB. Files that cannot be used are named after a reload. |
| Claude Code Switcher | `index`, `switch-profile`, `manage-mcp` | CC Switch for the profiles; nothing for MCP servers | Changes only the service, key and model in `settings.json`. Hooks, permissions and other settings stay, and a copy of the file is kept. Keys are never shown. |
| Nuxt | `search-component-theme`, `search-components`, `search-modules`, `search-nuxt-docs`, `quick-create`, `nuxt-dev-server` | None; a folder with own templates can be set | The lists come from `nuxt.com`, `ui.nuxt.com` and `api.nuxt.com`. New files never replace existing ones. Stopping a server asks first. |
| SVG64 | `encode-svg-from-text`, `encode-svg-from-file` | None | Starts with the selected SVG code or file. Up to 1 MB. |
| LetMeGoogleThat | `index` | None | Makes a link to `letmegooglethat.com` and copies it. |

## Services

Checked with a few public read-only requests on 24 and 25 December 2026.

- `letmegooglethat.com` and the three Nuxt addresses answer.
- Sourcegraph.com answers public searches and file requests without an account. The first results can take more than 10 seconds.
- The requests for notifications fit the schema of Sourcegraph.com. It has no batch changes, so those requests were compared with the schema that Sourcegraph published.

## Differences from the original

- **Sourcegraph** signs in with an access token only. The original also uses OAuth with a client id of its author.
- **Sourcegraph** sends no telemetry. The setting to turn it off is kept and has no effect.
- **Claude Code Switcher** keeps MCP servers in `.claude.json`, where Claude Code reads them. The original writes them to `settings.json`, which has no effect. A server that is turned off waits in protected storage of the system.
- **Claude Code Switcher** has no field for custom instructions: Claude Code has no such setting.

## Gaps

- **Sourcegraph**: Deep Search, batch changes and notifications were tested with a stand-in server, not with a real account. Deep Search uses the older addresses, because the new ones answered "not yet available" on Sourcegraph.com. People and teams among search results are left out. Only the first 100 batch changes and the first 200 changesets are shown. A Unix socket as connection proxy works only on a Mac.
- **Claude Code Switcher** was tested with a made-up database of CC Switch in a temporary folder, not with the app itself.
- **Nuxt** finds servers on the ports 3000 to 3010. Listing and stopping real processes was compiled but not tried; the tests use made-up processes.
- **Code Stash** guesses the language with simple rules, so a guess can be wrong. It can be changed in the form.
- The macOS Keychain, the real clipboard, selection and pasting, and the look of the screens in Tezbar were not checked.
