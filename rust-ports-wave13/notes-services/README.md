# notes-services

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| capacities | `open-spaces`, `search-content`, `create-weblink`, `create-task`, `save-to-daily-note` | Capacities desktop app running; `communicationToken` | Talks to the app on `localhost:10334`. Dates are typed, for example `2026-01-31 14:30`. |
| supernotes | `send`, `daily`, `create`, `search` | `apiKey` | `send` uses the selected text, or the clipboard. Opened cards are listed as recently viewed. |
| memos | `sendMemo`, `sendMemoForm`, `openMemoWebsite`, `memosList` | `host`, `token`; server 0.22 or newer | Files up to 32 MB. Search covers the loaded memos, up to 500. |
| karakeep | `bookmarks`, `lists`, `tags`, `createBookmark`, `createNote`, `createList`, `notes`, `highlights`, `stats`, `backups`, `quickBookmark`, `updateKarakeep` | `apiUrl`, `apiKey` | English and Chinese. `updateKarakeep` needs the server on this computer under Docker Compose, and asks before it changes anything. |
| fabric | `search-fabric`, `create-notepad`, `create-bookmark` | `apiKey` | Without a query, the latest items are shown. |

Text that could not be saved stays in the form and on disk, in the extension's data folder. If a
save got no clear answer, sending the same text again asks first, because it may have arrived.

## Gaps

- **Fabric sign-in:** the Store version signs in with OAuth through Raycast. This port does not;
  it adds one preference, `apiKey`, for a personal key from `fabric.so/settings/api-keys`.
- **Browser tab:** the open tab is read on macOS only. On Windows, `quickBookmark` and the bookmark
  forms use selected text or a copied link; `quickBookmark` asks before it saves a copied link.
- **Karakeep backups:** Download opens the server's address in the browser, so you must be signed
  in to Karakeep there.
- **Karakeep queries:** a smart list's query is typed. There is no builder; brackets and quotes are
  checked here, the rest by the server.
- **Karakeep in Chinese:** error messages and longer explanations stay in English.
- **Pictures:** Markdown pictures inside notes are shown as text, so that opening a note does not
  contact other servers. Karakeep page previews and Fabric thumbnails are loaded from the web.
- **Real services:** tests use a local fixture server and a fake `docker`. No real account, server
  or Docker installation was used.
- **macOS:** the code has a macOS branch, but it was not built or run there.
