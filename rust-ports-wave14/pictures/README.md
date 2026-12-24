# Pictures lane

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| xkcd | `index` | none | Titles come from the xkcd archive page. Read marks, history and the last comic are kept. |
| nasa | `apod`, `news`, `astronauts`, `spacecrafts`, `launches` | `apod` needs a free NASA key | Space data comes from The Space Devs, about 15 requests an hour, so it is kept for 15 minutes. |
| duckduckgo-image-search | `search-image` | none | DuckDuckGo sometimes refuses apps; the screen then offers the search in a browser. |
| hdri-library | `find-hdri` | none | Downloads show progress, can be cancelled and never replace a file. JPG is the site's tone-mapped picture. |
| try-museum | `find-art-by-color`, `search-art-from-clipboard`, `pick-color-from-screen`, `random-artwork` | none | A picked color is the mean of the screen area the user draws. |
| cover-art-search | `search-cover-art` | optional Capacities token | Setting a cover in Capacities asks first, and removes the uploaded image if linking fails. |
| your-name-in-landsat | `generate-name`, `show-history` | none | Up to 16 Latin letters. Places come from NASA's page at run time. |
| pick-your-wallpaper | `choose-wallpaper`, `set-as-wallpaper` | wallpaper folder | AI descriptions are a separate action that asks first; only file names and main colors are sent. |
| windows-default-wallpapers | `browse-wallpapers` | none | Windows only. Lists what this computer has, on Windows 10 and 11. |
| mozaika | `decode-site`, `search-references` | optional token | Free decodes have a daily limit. |

## Checked

`verify.py pictures` runs the unit tests, the protocol tests with synthetic host effects and a
local server, clippy, the production build and the import. The test build was also run once against
the public services without an account: every networked extension loaded real data except `apod`.

`set_wallpaper` in `src/shared.rs` has two versions. The `fixture-network` build only writes the path
to the file named by `TEZBAR_W14_WALLPAPER_LOG`; the real call exists only in production builds.

## Gaps

- The real wallpaper call was compiled on Windows but never run. The macOS versions (wallpaper,
  screen area, HEIC previews) were not compiled or run here.
- `apod`: api.nasa.gov answered HTTP 503 or timed out on 24 December 2026, so only the local server
  has shown a picture.
- Capacities, a Mozaika token and a personal NASA key were tested only against the local server.
- xkcd: a comic opens with Enter. Tezbar reports no selection changes, so there is no live preview.
- pick-color-from-screen: Tezbar has no single-pixel picker, so the user draws a small area.
- Grid tiles have one fixed picture size in Tezbar; the size settings change only the columns.
