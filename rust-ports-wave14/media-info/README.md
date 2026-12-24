# media-info

Ten Raycast extensions as native Rust executables. `src/shared.rs` holds what they share: page
loading with a ten-minute cache, paging, the stack of screens, and rows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| genius-lyrics | `index`, `lyric-search` | none | Song details and history. Lyrics are not shown; the main link opens the song's Genius page. A search by words shows at most 60 characters of the match. |
| odesli | `index`, `history` | none | Takes the argument, then the selection, then the clipboard. Works without a network; see Gaps. |
| setlist-fm | `search-by-artist` | free setlist.fm API key | Filters by year, city or tour; searches songs on YouTube, Apple Music and Spotify. |
| letterboxd | `search-movies-page` | none | Search through Letterboxd's API; details, release dates and reviews from the film's page. Reviews marked as spoilers are hidden. |
| series-rating-graphs | `search-shows` | none; a TMDB token only for SeriesGraph and TMDB pages | Ratings are a table in the page, ten seasons and sixty episodes per part. |
| binge-clock | `calculate-time` | see Gaps | Says that Binge Clock wants a member account. |
| discogs | `index`, `search-text`, `search-catno`, `search-barcode`, `search-current-track` | free Discogs token; none for `search-current-track` | The current track is read from Apple Music, on a Mac only. |
| spanish-tv-guide | `index` | none | Times are in the computer's time zone. |
| metacritic | `search-metacritic` | none | |
| neodb | `search`, `account` | NeoDB access token for `account` | |

## Gaps

- **binge-clock: the service is closed to apps.** On 2026-12-24 `/api/search_new/lost` answered 401
  `Members only. Sign in at https://www.bingeclock.com/sign-in/`. The command shows this and opens the
  website. Results, layouts and filters are written and tested only against made-up answers in the
  shape that the original extension reads.
- **odesli: the public API is gone.** On 2026-12-24 `api.song.link` answered 401
  `PUBLIC_API_ACCESS_DEPRECATED`. The smart link is built locally in the form that the website accepts,
  so the history has no title, artist or artwork, and a song that Odesli does not know is noticed only
  when the link is opened. Three such links opened: one from Spotify, one from YouTube and one from Apple Music.
- **discogs `search-current-track` on Windows** answers that it needs Apple Music on a Mac. The Mac side
  has a test with a fake `osascript`, which has not run yet: this lane was built on Windows.
- **setlist-fm, discogs, neodb `account`, TMDB lookups** were tested with a local server only, because
  they need a key. Without one, setlist.fm, Discogs and NeoDB answered 401 or 403 as expected.
- **series-rating-graphs** loads at most 2,000 episodes and says so when a show has more. Parts of a
  long table are switched with the actions Next Part and Previous Part, not with the arrow keys.
- AI tools of the original extensions are not ported.

## Checks

Run from the repository: `python rust-ports-wave14/tools/verify.py media-info`. On 2026-12-24 the searches
and details of genius-lyrics, letterboxd, series-rating-graphs, spanish-tv-guide, metacritic and neodb
`search` were also tried against the real services.
