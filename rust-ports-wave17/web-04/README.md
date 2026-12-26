# Web 04

Rust ports of eleven extensions for websites, working time, books and a VPN client. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `caschys-blog` | `latest-articles`, `search-blog`, `submit-tip`, `open-website` | None | Articles of stadt-bremerhaven.de from its feed. A tip becomes a draft in the mail program. |
| `ccfddl` | `search` | None | Computer science conferences with ranks and deadlines, from the files of ccf-deadlines on jsDelivr. |
| `literal` | `literal` | Email and password of literal.club | Books by reading status, status changes and reviews. |
| `namuwiki` | `search-documents`, `recently-changed-documents`, `trending-searches` | None | The Korean wiki namu.wiki. |
| `personio` | `trackTimeCommand`, `addPastTimesCommand`, `findEmployeeNumberCommand`, `attendancesCommand` | Client ID and secret of the company's API access, an employee number | Records working time and shows the attendances of a month. |
| `solidtime` | `manage-time`, `manage-projects`, `manage-clients` | Address and API key of Solidtime | Time entries, projects and clients. |
| `balatro-compendium` | `jokers`, `tarot`, `decks`, `planets`, `spectral`, `voucher`, `vouchersplus`, `enhancements`, `seals`, `tags`, `blinds`, `boosters` | None | The cards of the game Balatro. |
| `tennis-standings` | `atp-live-rankings`, `wta-live-rankings`, `atp-race`, `wta-race` | None | Rankings from tennisranks.bieda.it. |
| `surfs-up` | `index` | None | Forecasts of Windguru for three days. |
| `pritunl` | `index` | The Pritunl client, the ID of a connection, its PIN | Connects one VPN profile, or disconnects it. |
| `steam-player-counts` | `steamPlayerCounts` | None | Players of 64 games on Steam at this moment. |

## Behaviour worth knowing

- Changes at Literal, Personio and Solidtime are sent once. Without a clear answer the screen says that the change may
  have arrived and where to look, and a form keeps what was typed.
- `personio` asks before a working time is sent, as the original does. It uses the API with the credentials of the
  company, never the password of a person. Start and break are kept for the rest of the day, as in the original. Names of
  colleagues are not written to a file.
- `solidtime` asks before something is deleted. The key goes only to the server in the settings; a redirect is shown as
  a problem instead of being followed.
- `literal` keeps only the token of the sign-in, encrypted, and signs in again once when it has ended. Publishing a
  review and logging out ask first; the original asks only before the log-out.
- `pritunl` starts `pritunl-client` with a list of arguments. The PIN is typed into the question of the client, on macOS
  through the terminal that `/usr/bin/script` provides; the original passes it as an argument, where other programs can
  read it. The client only gives an order to the service of Pritunl, so the tunnel stays when Tezbar ends.
- `balatro-compendium` and `surfs-up`: texts, pictures and the list of spots are not in the package. They are read from
  the files of the original at one fixed commit and kept in the folder of the extension. After the first time the
  compendium works without a network.
- `caschys-blog` follows a redirect of the feed only within the blog's own hosts. Articles are kept for ten minutes, the
  conferences of `ccfddl` for a day; when a refresh fails, the saved list stays and says so.
- `namuwiki` stops when the site wants to check that a person is reading, and offers the wiki in the browser.
- `steam-player-counts`: thirteen numbers of games in the original belonged to other games. They were corrected with the
  Steam store. The entry "VALORANT" had the number of Starfield, and VALORANT is not on Steam, so it is called Starfield.

## Gaps

- Nothing was tried with a real account at Literal, Personio or Solidtime, or with a real VPN. The tests use canned
  answers and a stand-in for the client of Pritunl.
- `namuwiki`: the address behind `trending-searches`, search.namu.wiki, no longer existed in December 2026. The command
  asks for it and explains this when it fails.
- `caschys-blog`: the headlines that the original places in Raycast's root search have no counterpart in Tezbar. They and
  their four settings are left out. The blog asks crawlers not to visit its search; the port asks only for what a person
  typed.
- `personio` shows the first page when a company has more employees or attendances than one answer holds, and says how
  many there are. It was not possible to check how the service divides them.
- `solidtime` shows the time entries of the first answer, as the original does.
- `pritunl`: a connection that also needs a one-time code or a sign-in in the browser has to be started in Pritunl. The
  port says so. An old client that cannot ask for the PIN has to be updated.
- `surfs-up` and `namuwiki` read web pages, so a new design can break them. The screens then say so. "Open in Windguru"
  is an addition.
- Tools for Raycast AI are not ported.
