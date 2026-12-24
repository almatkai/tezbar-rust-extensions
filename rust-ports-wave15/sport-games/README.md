# Wave 15: sport-games

Ten Rust process extensions in one Cargo workspace. `src/shared.rs` holds what they have in common:
feeds with a short cache, times, the navigation stack and rows. The tests use a local server and
temporary folders only.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `fotcast` | `matches`, `favorites` | none | Reads the public pages of fotmob.com. Live matches update by themselves every minute. Favorites stay on this computer. |
| `laliga` | `standing`, `result`, `other`, `club` | optional API key | Reads the public pages of laliga.com, including the second division and Liga F. The key is used for old tables, full squads and complete cup lists. |
| `bundesliga` | `table`, `result`, `club` | none, the default key works | Tables, matches and the ticker come from the website, clubs and players from the data service. Live matches update every minute. |
| `hevy` | `search-workouts`, `search-routines` | API key (Hevy Pro) | Loads further pages while scrolling. A workout can be copied as Markdown. |
| `fitdesk` | `start-workout`, `browse-exercises`, `view-statistics`, `exercise-reminder` | none | 24 exercises with own instructions. The reminder lives in the tray or menu bar, returns after a restart and can be paused or removed there. |
| `yazio-tracker` | `view-daily-goals`, `view-daily-foods`, `log-food` | Yazio user name and password | Logging asks first and sends the entry once. The access token is kept in memory only. |
| `eurovision-song-contest` | `explore-contests`, `explore-entries`, `wins-leaderboard`, `explore-countries` | none | All contests are loaded in the background once, a few at a time, and kept on this computer. |
| `freetogame` | `search-games` | none | Platform and category filters, sorting and a details panel. |
| `geforce-now` | `launch-game` | GeForce NOW app, signed in | Windows only. Uses the app's own session to read the library. A game without a Start menu shortcut gets one when it is started. |
| `playnite-launcher` | `play-game` | Playnite with the plugin FlowLauncherExporter | Windows only. |

## Gaps

- `fotcast`: FotMob refuses apps that ask for its list of all matches (HTTP 403, `TURNSTILE_SILENT`).
  The day therefore shows seven big leagues plus up to eight favorite leagues and eight favorite teams.
- `laliga`: the data service refuses the default API key (HTTP 401). Without a working key there are no
  tables of past seasons, the squad is the line-up of the last match, and the cups show only matches
  of up to six LaLiga clubs. Each of these screens says so.
- `yazio-tracker`: `useMockData` is kept as a setting, but the commands then explain that this version
  shows no made-up data. Signing in uses the client id and secret that the npm package `yazio`
  publishes, as the Raycast extension does. It was tested only against the local server, because
  there is no test account.
- `hevy` was tested only against the local server, because a key needs a Pro account.
- `geforce-now` was tested with a local server and invented files. The session file, the library query
  and starting a real game were not tried with a real account.
- `playnite-launcher` was tested with an invented library, without Playnite. Icons are shown when they are
  PNG or JPEG files, or .ico files with a PNG inside, up to 256 KB each.
- The Raycast AI tools of these extensions are not part of the port.

On 24 December 2026 the opening screens and some detail screens of `fotcast`, `laliga`, `bundesliga`,
`eurovision-song-contest` and `freetogame` were also opened with the real services. None of the matches seen was live,
so live scores were tested only against the local server.
