# Fun 04

Rust ports of 9 extensions: a football game, a study clock, web statistics, a game database, Disney
characters, cocktails, a list of bug bounty programs, a turning donut and Snake.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `fantasy-premier-league-rankings` | `my-team`, `price-changes`, `players`, `fixtures`, `history`, `rankings`, `menu-bar`, `open-team` | Team ID, in the settings or asked for once | Public data of the game, no sign-in. The points of a running gameweek are added up here, with the bonus that is not confirmed yet. |
| `focus-flow` | `create-team`, `join-team`, `team-settings`, `start-session`, `stop-session`, `leaderboard`, `modify-session`, `my-stats`, `menu-bar` | A Discord webhook, or the code of a team | The leaderboard is one message in a Discord channel. See "The study clock". |
| `fathom-analytics-stats` | `browse-pageviews`, `browse-referrers`, `browse-devices`, `browse-browsers`, `browse-countries`, `current-visitors-menu-bar`, `current-visitors`, `open-dashboard`, `open-site-settings` | API token and site ID | The chosen period is kept for each list. |
| `arc-helper` | `search-items`, `search-arcs`, `search-quests`, `event-timers`, `traders`, `open-map`, `blueprints` | None | For the game ARC Raiders, with data from metaforge.app. It has nothing to do with the browser Arc, so it works on both systems. |
| `disney` | `index` | None | Data from disneyapi.dev. Favourites are kept here with their details. |
| `cocktail-db` | `search-cocktail-by-name`, `search-cocktail-by-ingredient` | A key of TheCocktailDB, see Gaps | Recipes with ingredients and measures. |
| `public-bug-bounty-and-vulnerability-disclosure-programs` | `index` | None | The list of ProjectDiscovery on GitHub. Only `http` and `https` addresses can be opened. |
| `donut` | `show-donut` | None | About ten pictures a second. It stops after a minute. |
| `nano-games` | `play-nano-snake` | None | Steer by typing WASD or HJKL. The best score is kept. |

## The study clock

- A session is a saved start time, not a running process. It goes on while Tezbar is closed.
- While no command is open and the menu bar item is off, nothing counts visibly, nothing reminds the
  user to stop, and Discord is not told anything. The time is worked out when the session is stopped.
- Discord is written first, then the own numbers. If Discord cannot be reached, the session goes on
  and can be stopped later.
- Deleting a session, resetting all times, leaving a team and replacing one ask first. "Cancel" is
  the default answer.
- Everybody with the team code can write into the Discord channel. The forms say so.

## Secrets

- The webhook of a team, and the Fathom token of the menu bar item, are encrypted for the current user
  on Windows (DPAPI) and kept in the login keychain on macOS. Leaving the team or removing the item
  deletes them. The other keys stay in the settings of Tezbar.
- The Fathom token goes to `api.usefathom.com` only, in a header.
- TheCocktailDB takes its key only as a part of the address. No message shows that address.

## Gaps

- `cocktail-db`: the original had a key built in; this one asks for a key. TheCocktailDB names the
  test key `1` for development and learning and wants a supporter key for a published app, so the
  test key is named on the setup screen and not used by itself. With it, a search by ingredient
  showed one drink.
- `public-bug-bounty-and-vulnerability-disclosure-programs`: the file the original reads is gone. The
  same project moved it to `dist/data.json`, which is read now.
- `fantasy-premier-league-rankings`: on the pitch the shirts are plain and carry the letters of the
  club, because Tezbar draws no pictures inside a drawing. `open-team` without a Team ID says to run
  `my-team` first and does not open it.
- `fathom-analytics-stats`: `current-visitors` shows a message; Tezbar has no changing subtitle in the
  launcher. Periods that end in the past also send the end date.
- `arc-helper`: no widgets, and no item pictures inside tables.
- `focus-flow`: after leaving a team the name stays on its leaderboard, as in the original.
- `nano-games`: the board is in the list and not in the search field, which Tezbar does not let an
  extension change while a view is open.
- Tezbar does not run commands by the `interval` in the manifest. The menu bar items refresh
  themselves; changed settings reach them when their command is run again. Their icon is fixed.
- Protocol tests ran against local stand-ins for the services and the app. Nothing was tried inside
  Tezbar itself, or with a real Fathom account, Discord channel or supporter key. The public
  services were asked a few times without credentials.
- The macOS keychain code compiles but never ran: the tests use a file in its place. The encryption
  on Windows was tested for real.
- AI tools are not included.
