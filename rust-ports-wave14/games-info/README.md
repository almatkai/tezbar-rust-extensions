# games-info

Ten Raycast Store extensions about games, esports, football and anime, ported to Rust. Check them
with `python rust-ports-wave14/tools/verify.py games-info`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `steamgriddb` | `browse` | SteamGridDB API key | Grids, heroes, logos and icons. Downloads go to the chosen folder or Downloads and never replace a file. |
| `protondb` | `browse` | none | Games come from the Steam store search, ratings from ProtonDB. |
| `board-game-geek` | `index` | BoardGameGeek access token | The first 20 games of a search have details beside the list. |
| `yu-gi-oh-card-lookup` | `search-card` | none | YGOPRODeck. Needs four letters, shows up to 200 cards and remembers the card type. |
| `modrinth` | `search` | none | Up to 100 projects per search, with their versions. "Download File" opens the file's address in the browser. |
| `lol-esports` | `show-schedule`, `show-standings` | none | Both commands share the chosen league. "Add to Calendar" opens an `.ics` file in the calendar app. |
| `esports-pass` | `matches`, `results`, `tournaments` | none | Each command remembers its game. |
| `ligue-1` | `table`, `result`, `club` | optional favourite club | Ligue 1 and Ligue 2 from the 2023 season on. |
| `anilist-airing-schedule` | `index` | none | AniList. Streaming sites are actions of the detail screen. |
| `laby-net` | `profile-search`, `skin-search`, `cape-search` | none | Keeps the last 15 opened players. See the gap below. |

`src/shared.rs` holds the common screens, the one-minute cache and a small HTML-to-Markdown
converter.

## Gaps

- `board-game-geek`: BoardGameGeek now refuses requests without the token of a registered
  application (HTTP 401). The port adds a password setting, `apiToken`, that the original does not
  have. Without it the command explains this and offers the website.
- `protondb`: the search service of the original, `steam-search.vercel.app`, is retired (HTTP 410).
  The Steam store search replaces it.
- `laby-net`: laby.net answers player searches and profiles with a browser check (HTTP 428). The
  port does not try to pass it. It asks Mojang instead, which finds exact names only and knows the
  current skin and cape, but no name history, views or badges. Skins and capes still work.
- `lol-esports`: the original adds a match to a chosen calendar by AppleScript. Here the calendar
  app opens the match and asks. The original's AI tools are not ported.
- `ligue-1` and `laby-net`: the original's widgets are not commands and are not ported.
- `protondb`: another extension cannot open it with a game already chosen, because the extension
  SDK does not pass Raycast's launch context.
- `yu-gi-oh-card-lookup`: card pictures are left out, because each view would load them from
  YGOPRODeck's servers.

## Not checked against the real service

- `steamgriddb` and `board-game-geek`: successful answers need a key or token. Both services were
  only seen refusing requests without one.
- `lol-esports`: the service was only seen refusing a request without a key. The port sends the key
  of the public website, taken from the original's source. The shape of the answers comes from there too.
- `esports-pass`: `matches` and `tournaments` were empty on the day of the check.
- macOS: nothing was compiled or run there.

The other commands were run once against the real services on 24 December 2026.
