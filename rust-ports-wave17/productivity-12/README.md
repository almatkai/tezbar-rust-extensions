# Productivity 12

Nine extensions as native Rust programs for macOS and Windows. None was dropped, and none is limited to macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `one-tab-group` | `index` | Pro or Lifetime license key | Reads the sessions that the browser extension synced. It was renamed Tab Deck and moved to tabdeck.so. |
| `daily-sites` | `dailysites`, `addsite`, `importsites`, `exportsites` | Folder for exports | Sites with categories, kept on this computer. XML import and export. |
| `rize-io-sessions` | `start-session`, `stop-session`, `extend-session` | Rize API key | `stop-session` runs without a window. |
| `vmware-vcenter` | `vm`, `host`, `network`, `datastore` | Servers are added in the command | Power, console and remote desktop. Needs the REST interface of vCenter 7 or later. |
| `yr-weather-forecast` | `yr` | None | 48 hours, nine days or one day, as a graph or tables. Favorites. |
| `distraction-tracker` | `track-distraction`, `list-distractions` | None | Notes stay on this computer. |
| `masscode` | `index` | massCode running with API integrations, a token | Asks only 127.0.0.1. |
| `wrike` | `search` | Permanent token | Search by title; the description is shown as text. |
| `snapask` | `snap-ask` | API key; base URL and model optional | OpenAI or a compatible service. |

## Changes and questions

- **vCenter power actions** always ask first, name the machine and the server, and are sent once. Only when vCenter refuses an expired session is the order sent again after a new sign-in; vCenter had not carried it out.
- **vCenter certificates** are checked by default; the original did not check them. The setting that turns this off counts only for the servers the user added. Certificates that the operating system trusts are accepted.
- **vCenter lists** are kept for an hour, as in the original. Details of the machines load for up to eight seconds; the rest follows the next time or with Refresh.
- **One Tab Group:** the old domain onetab.group lapsed and belongs to somebody else, so nothing is sent there. The service takes the license key only as part of the address; it has no header for it.
- **Weather:** the place search starts on Enter, not while typing, because OpenStreetMap does not allow a search at every key. MET Norway is asked again only after its `Expires` time, also after "Refresh & Clear Cache".
- **Daily Sites:** an import adds only new addresses. Replacing a file, deleting, and opening more than ten sites at once ask first.
- **Distraction Tracker:** the planning mark follows its own checkbox; the original showed the one for internal triggers. A damaged file stays as it is until the user puts it aside.
- **SnapAsk** starts with `gpt-6-luna`, because `gpt-4o-mini` shuts down on January 14, 2027.
- **Settings left out:** `debugMode` of the weather extension, which only wrote to a developer console.

## Secrets

- Keys and tokens are password settings and are sent in a header, except the license key above.
- vCenter passwords are in a file encrypted for the Windows user, or in the login keychain on macOS. They are sent only to sign in. A changed address or user name needs the password again.
- A console ticket from vCenter works once and is handed to VMware Remote Console without being stored. Remote desktop gets only the address.

## Gaps

- One Tab Group shows synced sessions, not the tabs that are open now, as in the original. Without the browser extension and a license there is nothing to show.
- Daily Sites cannot fill in the address of the current browser tab, and the export folder is typed as text.
- massCode shows the code beside the first 30 results; for the others there is "Show Code".
- Tezbar draws no text inside pictures, so the scale of the weather graph stands below it. Times are those of this computer, not of the place.
- vCenter guest systems have names instead of logos.
- Not tried with real accounts, a real vCenter server, VMware Remote Console or a real remote desktop: the tests use local stand-ins.
