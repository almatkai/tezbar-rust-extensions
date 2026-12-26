# Lane web-02

Seven Raycast extensions as native Rust programs for Windows and macOS. None is limited to macOS. `fmhy-search` was
dropped before the port and is not in `lanes.json`. `src/kit.rs` holds what they share (screens, rows, tiles, forms, faults),
`src/signin.rs` the sign-in with an application of the user, `src/secrets.rs` encrypted storage, `src/pictures.rs`
previews of pictures and `src/tray.rs` the menu bar item.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| myanimelist-search | `index`, `manage-watchlist` | client ID of an own MyAnimeList application | Searching needs only the client ID; the watchlist needs a sign-in. |
| jetpack-commands | 46 commands | client ID and secret of an own WordPress.com application | Ten commands open a fixed page and need no setup. The others list the sites of the user. |
| jules-agents | `launch-session`, `list-sessions`, `list-sources`, `menu-bar` | Jules API key | Starting a session, writing to it, and approving or declining a plan ask first and are sent once. |
| skyscanner-flights | `search-flights`, `search-flights-manual` | none; an AI in Tezbar for free sentences | Opens the search on skyscanner.com. Two airport codes, and the form, work without an AI. |
| rateyourmusic-search | `rym-search` | none | Opens the search in the browser. |
| clippyx | `caption`, `text`, `similar` | the ClippyX server of the user | http only to this computer or to the address in the settings. |
| lgtmeow | `choose-lgtm-image` | none | Copies or pastes a picture as Markdown. |

## Signing in

The application ids of the original authors and of Raycast are not used. The user registers an application at
WordPress.com or MyAnimeList with the redirect address from the settings, `http://localhost/callback` by default.
Nothing answers at that address: the user copies it from the browser and pastes it into the command. Tokens are kept
encrypted, belong to one client ID and are removed by "Sign Out".

## Safety

- The name of a site never decides about the host of an address. The tests compare the address of every Jetpack
  command with the one of the original, for sites with unusual names and of all kinds.
- After a request to Jules without a clear answer nobody knows whether it arrived. The notice says so, and nothing is
  sent again.
- Clearing a cache, switching the edge cache, resetting the SSH password and removing a title from the watchlist ask first.
- clippyx opens only files that are pictures; for others it offers to show them in their folder.

## Services

- The list of airports is the one of OpenFlights, as in the original, and is kept for later searches.
- rateyourmusic.com refuses automated requests, so its pages were not checked; the command only opens the browser.

## Gaps

- myanimelist-search, jetpack-commands, jules-agents and clippyx were tested only against local stand-ins, because they
  need an account or a server. MyAnimeList, WordPress.com and Jules did answer live requests without a key, by asking
  for one.
- jetpack-commands has 46 commands. That is the number in the manifest of the original too.
- jules-agents lists at most 300 sessions and 1000 activities of a session, and says so when activities are cut.
  Pictures inside messages become links, and pictures of Jules are under "View Media". The menu bar shows a sign and
  a number in place of a different icon for every state, and a click with the right button copies nothing.
- skyscanner-flights leaves out the tracking part of the address.
- myanimelist-search does not keep suggestions between two openings of the command.
