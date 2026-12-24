# media-c

Twelve Raycast extensions as native Rust executables. `src/shared.rs` holds what they share: page
loading with a cache, paging, the stack of screens, rows, saved choices and pictures.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| apple-books | `index` | none | Search through Apple's public iTunes search; the chosen kind and the details panel are remembered. |
| chords-and-tabs | `guitaretab`, `songsterr` | none | Results open in the browser; the tabs themselves are not shown. |
| douban | `search-movies`, `search-books`, `search-music`, `search-groups`, `search-users`, `search-sites`, `search-games` | none | Read from Douban's search page. No covers; see Gaps. |
| guitar-chords | `chords-quickfind`, `chords-search` | none | Chord data is downloaded once from the public chords-db project and kept; the diagrams are drawn by the port. |
| itch-io | `index`, `my_games` | itch.io API key for `my_games` | Search uses the public feeds. |
| kinopoisk | `searchMovie` | API token | |
| music-link-converter | `index`, `manage-providers` | none | Reads the public song.link page; see Gaps. |
| navidrome | `search`, `recently-added`, `most-played`, `playlists` | server address, user name, password | Covers are fetched by the port, so no login data gets into a picture address. |
| plex | `index`, `sessions` | server address, token | 60 titles per page. Active sessions refresh every 10 seconds. The token is sent as a header only. |
| ratingsdb | `search-ratings`, `view-watchlist` | OMDb key, WatchMode key | Ratings, episodes, streaming services, a watchlist and an AI overview through Tezbar's own AI. |
| sonos | `play-pause`, `set-group`, `now-playing`, `increase-volume`, `decrease-volume`, `next-track`, `previous-track` | speakers in the same network | The menu refreshes every 15 seconds. |
| tmdb | `search`, `now-playing`, `top-rated`, `upcoming-movies`, `get-episode-info` | TMDB API key or read access token | The current show is a setting: a name or a TMDB ID. |

## Gaps

- **music-link-converter: the public API is gone.** On 2026-12-24 `api.song.link/v1-alpha.1/links`
  answered 401 `PUBLIC_API_ACCESS_DEPRECATED`. The port reads the links from the public song.link page,
  which answered 200 the same day. It breaks if that page changes its form, and the services offered
  can depend on the country of the caller.
- **douban and chords-and-tabs `guitaretab`** read web pages, so a new page layout breaks them.
- **douban shows no covers.** Its picture host answered 403 and 418 to requests that do not come from a
  Douban page. The port does not pretend to be one.
- **itch-io** offers 44 categories, fewer than the original. The old address form of a category feed
  answers 404; the new one is used.
- **plex** searches titles only, while the original also looks at genres and people. The random order
  shows one page.
- **tmdb** lists streaming offers for the United States only, as the original does.
- **sonos** was never tried with real speakers. Search in the network is compiled out of the test build,
  so that part has no automated test; commands, groups and the menu ran against made-up speakers.
- **itch-io `my_games`, kinopoisk, navidrome, plex, ratingsdb and tmdb** ran against a local server only,
  because they need a key or a server. Without a valid key kinopoisk, OMDb, WatchMode and TMDB
  answered 401, so those services exist.
- AI tools of the original extensions are not ported.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.

## Checks

Run from the repository: `python rust-ports-wave16/tools/verify.py media-c`. On 2026-12-24 the response
shapes of iTunes, Guitaretab, Songsterr, Douban, the itch.io feeds, chords-db and song.link were also
looked up on the real services. The ports themselves were tested with local answers in those shapes.
