# live-status

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| github-status | `index` | None | Overall state, incidents, planned maintenance and components. |
| premier-league | `table`, `match`, `fixture`, `club`, `player`, `award` | None; `club` marks a favorite, `filter` chooses the menu in Matches and Fixtures | Seven competitions and earlier seasons. Match pages have goals, line-ups, commentary and the league's report. |
| fotmob | `matchday`, `favorite`, `team`, `player`, `league-table`, `match-detail`, `search-players`, `search-teams`, `favorite-league-tables`, `favorite-upcoming-matches` | None; the ID commands take the number from a fotmob.com address | Favorites are stored on this computer. The two favorites commands load up to 12 teams or leagues. `matchday` is limited, see Gaps. |
| world-cup | `index`, `menubar`, `score-subtitle` | None; `daysToShow` for the menu, `country` for the wording of alerts | The menu and the goal alerts survive a restart through background leases. |
| chess-com | `play-1-min` and eleven more | None | Opens the website's new-game page with the time control filled in. Starting the game is left to the website. |

Kick-off times are shown in the computer's time zone. Only a match that is being played is
polled: lists every 60 seconds, an open match every 30. The World Cup menu asks once a minute
during a match, otherwise at most every six hours, and not at all once every match is over.
Club badges, flags and photos are loaded from the services; none are bundled.

The feeds are unofficial. On 2026-12-23 each answered a plain request with the client's own
name, without keys or special headers, except the one named first below. On 2026-12-24 the built
premier-league, fotmob and world-cup were run once against the real feeds and showed current data.
Everything else was tested with a local server.

## Gaps

- **FotMob's match calendar** (`/api/data/matches`) answers 403 with a bot check, and the site's
  `robots.txt` excludes `/api/`. The port never calls it. Match Day says so, finds matches by team
  name, and links to the website and to the matches of favorite teams.
- **FotMob pages:** teams, players, leagues and matches are read from the data inside the public
  web pages, which `robots.txt` allows. A redesign of the site can break this; the commands then
  say that the page has changed.
- **Live, postponed and shoot-out states:** no match was being played while this was written.
  Results after extra time and penalties were seen in real data. The names and codes for running,
  postponed, abandoned and cancelled matches come from the upstream source and general knowledge
  and were tested only with made-up answers.
- **Launcher subtitle:** the host cannot change a command's subtitle and does not run `interval`
  commands. `score-subtitle` therefore tells the score when it is run, and announces goals as
  system notifications from its own background loop.
- **Windows tray:** Windows shows no text beside a tray icon. The score is in the tooltip and the
  menu.
- **The World Cup is over**, so the menu and the alerts were only tested with made-up matches.
- **Not ported:** the Raycast AI tools of world-cup and the widgets of premier-league.
- **macOS:** the code has no Windows-only parts, but it was not built or run on macOS.
