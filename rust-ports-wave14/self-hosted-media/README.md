# self-hosted-media

Rust ports of ten Raycast extensions for services that people mostly run themselves.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| jellyfin | `list-movies-series`, `list-collections`, `scheduled-tasks`, `recent-sessions` | Server address, user ID, API key | Tasks refresh every 3 seconds, sessions every 5. Stopping a task and sending a command ask first. "Copy Stream URL" puts an address with the API key in the clipboard and says so. |
| immich | `api-keys`, `explore`, `library` | Server address, API key | 60 photos per page. A new key goes to the clipboard only. Deleting a key asks first. |
| umami | `show-profile`, `view-websites`, `view-users`, `view-websites-menu-bar` | Cloud: API key. Own server: address with `/api`, user ID, APP_SECRET | Numbers are for the last 24 hours. The menu refreshes every 5 minutes and returns after a restart; its settings are kept encrypted (DPAPI, or the macOS Keychain). "Remove This Menu" ends it. |
| linkace | `add-link-to-linkace`, `quick-add-link` | Server address, API token | `quick-add-link` takes its argument or the clipboard. |
| kutt | `create-link`, `search-links` | API key; address for an own server | See "Kutt address". |
| homebox | `home`, `search-items`, `search-labels`, `search-locations` | Server address, user name, password | Works with the current names (entities, tags) and the older ones (items, labels, locations). |
| papra | `organizations` | API token; address for an own server | Documents, tags, file import. Deleting asks first. |
| owncloud | `search-files` | Server address, user name, password | An app password works too. |
| seafile | `search-files` | Server address, user name, password | Search needs Seafile Professional or a server with search. Downloads open in the browser. |
| freshrss | `index`, `today`, `starred`, `random`, `feeds` | Server address, user name, API password | Opening an article marks it as read. See "FreshRSS search". |

Sign-in tokens stay in memory. Servers without https are accepted, because many of these run in a
home network; the password or key then travels unencrypted.

## Kutt address

The default of `kutt_url` is still `https://kutt.it`, as in the original. Kutt's own README says
that this domain no longer belongs to the project and may be a phishing site, and that `kutt.to`
replaces it. The port therefore sends requests for `kutt.it` to `kutt.to`; the key never goes to
the old domain.

## FreshRSS search

The API of FreshRSS cannot search. The port signs in to the website for that, which works only if
the API password equals the normal password. Otherwise the search says so; the rest still works.
Both forms of the website's sign-in are supported: the challenge of version 1.24 and the plain
password field of the current development version.

## What was tested

On Windows: 49 unit tests, 26 protocol tests against local fake servers, and the import of all ten
packages into Tezbar beta.35. The fake servers follow the public documentation and source code of
each service. The Umami token was compared with values computed in Python.

Not tested: any real server or account, a real tray, and macOS.

## Gaps

- Jellyfin: remote commands that need a track, a repeat mode, a bit rate or a media item are not
  offered. The others are.
- Jellyfin and Immich: one screen holds about 1.5 MB of pictures. Further tiles show an icon.
- Immich: files over 300 MB can be neither copied nor saved. The permissions offered for a new key are
  the 126 that the published specifications of 1.140.0, 2.0.0 and 4.0.0-rc.0 share.
- Kutt: when editing, an empty field keeps its value. The API cannot remove a description or an
  expiry, and it removes the password unless it is typed again.
- Papra: files over 200 MB cannot be uploaded.
- ownCloud: at most 100 results per search, because the server cannot page them.
- Umami: the menu keeps the settings it was started with. Run the command again after changing them.
- The search text stays in the field when a screen is opened from a list; an extension cannot clear it.
- The AI tools of the originals are not included.
