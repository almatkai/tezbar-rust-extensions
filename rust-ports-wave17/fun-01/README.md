# fun-01

Ten Raycast extensions in native Rust. Only Dropbox needs an account. Everything runs on Windows and
macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| browsers-profiles | `index` | an installed browser | Lists the profiles of Chromium and Firefox browsers and opens the browser with one of them. |
| capture-fullpage-of-website | `screenshot-full-page` | an installed Chromium browser | Loads the page in a hidden browser with an empty profile and saves a PNG on the desktop or in the chosen folder. |
| chatgpt3-prompt | `index` | connection | Prompts from the public awesome-chatgpt-prompts list. |
| nba-game-viewer | `upcoming-games`, `standings`, `headlines`, `scores` | connection | Public feeds of ESPN for the NBA and the WNBA. |
| polished | `convert-hex`, `convert-rgb`, `contrast-ratio`, `color-utilities` | none | Own colour code; no library of the original. |
| raycast-arcade | `tetris`, `dino`, `wordle`, `snake`, `game2048`, `search` | connection for Wordle | Tetris, Chrome Dino, Wordle, Snake and 2048 with the rules of the original. |
| raytyping | `raytype` | none | Typing test with 10, 25, 50 or 100 words. |
| rss-reader | `feeds`, `subscription-form`, `stories` | a feed address | RSS, RDF and Atom feeds. Finds the feed of a website. A password in an address is kept encrypted. |
| snake | `snake` | none | Snake on a wide field; every food makes it faster. |
| the-blue-cloud | `search-dropbox-files` | Dropbox access token, or an own Dropbox app key (new setting) and a sign-in | Browses, searches and downloads. The sign-in is kept encrypted. |

## Games

The rules, speeds, scores, titles and actions follow the originals. They keep no best scores, and
neither does this port. What differs:

- Every game but Wordle uses the whole window instead of a list with a text next to it, so letters
  work as keys without a search field. "Help / Pause" is the page that "Pause" opens.
- W, A, S and D steer everywhere, also in 2048 and in the snake extension, which only had arrow keys.
  The shortcuts with Shift, or with Cmd+Shift (Alt+Shift on Windows), and an arrow key are
  registered, but Tezbar does not pass most arrow keys on to an extension. A held key does not
  repeat.
- The app does not tell the text size, so there is one size: 30 by 18 cells for Snake in the arcade,
  88 columns for Chrome Dino (106 or 92 in the original) and 88 by 18 for the snake extension
  (90 to 104 columns). A page has room for 90 columns.
- Chrome Dino has no sounds: Tezbar plays only MP3 files, and the recordings may not be copied. Its
  drawings are new. It moves at the original speed of 40 steps a second, but is drawn about 20 times.
- Wordle loads the original's word lists from its public repository when it is first opened, and
  keeps them. In the original a yellow letter could take the place of a green one further right; here
  green ones go first. The countdown ends at midnight in UTC, when the word really changes.
- Tezbar cannot empty the search field, so in Wordle a word stays there after it was sent. The next
  one can be typed right after it; the row shows what will be sent.
- When the daily word cannot be loaded, Wordle shows the reason and "Refresh" instead of closing.
  An unlimited round keeps its word when Wordle is opened again.
- Letters and digits in pictures are drawn as lines, because the app has no fonts for pictures.
## Checked

`python rust-ports-wave17/tools/remote.py fun-01` passed on macOS and Windows on 25 December 2026. The
protocol tests use a local server, a fake browser, made-up browser profiles and synthetic clipboard,
paste and dialog calls. Public requests confirmed which fields ESPN, the prompt list and the daily Wordle send, and the format of the word lists.

## Gaps

- browsers-profiles: Tezbar has no links to a command, so "Copy Deeplink" became "Copy Profile Name".
  Arc, Helium and Orion are found on macOS only.
- capture-fullpage-of-website: a picture is at most 16384 pixels high; the result says so when a page
  is higher. Pages that need a sign-in show their sign-in page, because the profile is empty.
- raycast-arcade, rss-reader: no AI tools and no widgets for the root search.
- raytyping: the host cannot empty the search field, so after a reset the old text stays there. It
  does not count.
- rss-reader: the form does not fill in the address of the open browser tab.
- the-blue-cloud: Raycast's own Dropbox app cannot be used, so a sign-in needs an own app key. No real
  account was tried; the answers in the tests follow Dropbox's documentation. A download may take 280
  seconds.
- Nothing was tried in the app itself, with a real browser or with the real keychain of macOS.
