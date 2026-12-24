# notes-and-home

Ten extensions, checked with `python rust-ports-wave14/tools/verify.py notes-and-home`. The tests use a local
server and synthetic host effects. No real account, key, Evernote library, browser tab or Homey was used.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| evernote | search-notes, search-tasks | Evernote desktop app, signed in | Reads the app's local database read-only. The search also ignores case in Cyrillic. |
| hackmd | browse-notes, view-release-notes, create-note, view-history | API token; own server address optional | Pins are kept per workspace on this computer. Release notes come from the public page, without the token. |
| lunatask | new-task, add-area, list-areas | Access token and default area ID | Area names and IDs are in Windows DPAPI or the macOS Keychain. IDs are never shown. |
| workflowy-inbox | index, view | API key and the link of the inbox bullet | `view` starts at the top level or a shortcut and goes into bullets. |
| twos | add-thing, search-things, create-list | API key | Opens NewTwos if it is installed, otherwise the browser. |
| shiori-sh | search-links, save-link, save-tab, menu-bar | API key | The menu refreshes every 5 minutes and returns after a restart. Its key is in DPAPI or the Keychain. |
| mastodon | post-simple-status, post-status, bookmark, my-status, home, menu-bar-notifications | Server address, then sign-in in the browser | The server shows a code that is pasted into Tezbar. The token is in DPAPI or the Keychain. Posts, boosts and deletions ask first. |
| bring | index | Email address and password | The sign-in token stays in memory. |
| homey | flows, devices | Address and API key of a Homey Pro (new preferences `address`, `apiKey`) | Uses the local Web API. Lists refresh every 30 seconds. |
| penpot | search-files, search-projects | Access token | Only design.penpot.app, like the original. |

## Gaps

- **homey**: the original signs in through Raycast's own OAuth service, which Tezbar cannot use. This port needs an
  API key from a Homey Pro (Early 2023) or later, and a connection to it at home. Homey Cloud, Homey Bridge and older
  Homey Pros do not work.
- **shiori-sh `save-tab`**: on Windows the page address is read through UI Automation, on macOS through a browser
  script. The tests give the address to the command, so neither way was tried with a real browser in this lane. The code is a
  copy of `wave13/web-links/src/wayback_machine/tab.rs`. Firefox has no such script on macOS.
- **mastodon**: posts with a poll cannot be edited, because the API would remove the poll. `openNotificationWith` is used
  when Tezbar supplies an app; no app picker was found in the settings of beta.35, and then the browser opens.
- **bring**: the service has no public API. The port uses the one of the Bring! website, as the original does.
- **AI tools** of the originals are not ported.
- **macOS** code (Keychain, browser script, Evernote folders) was not compiled or run here.

The services answered unauthenticated requests on 2026-12-24 (HTTP 401 for the APIs of HackMD, Lunatask, Workflowy, Twos,
Shiori, mastodon.social, Bring! and Penpot). Nothing was checked with a real account.
