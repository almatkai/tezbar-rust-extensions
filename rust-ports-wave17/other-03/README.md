# Lane other-03

Twelve Raycast extensions as native Rust programs for Windows and macOS. None was dropped and none is limited to
macOS. `src/kit.rs` holds what they share (screens, rows, tiles, forms, faults), `src/markup.rs` reads HTML and XML,
`src/feed.rs` reads RSS feeds.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| mlb-scores | `index`, `searchPlayers`, `standings` | none | Today's games with inning table, box and pitches; live games are asked again every 15 seconds. |
| mood | `record-mood`, `search-moods`, `view-charts` | none | The diary stays on this computer. Deleting asks first. |
| homepage | `services`, `bookmarks` | address of the user's Homepage | Groups inside groups, and the icon names of the dashboard. |
| drug-search | `search-drugs` | none | openFDA records in the words of the source, with its disclaimer and the date of the data. |
| smartthings-connector | `show-lights`, `show-location-mode`, `show-rooms`, `show-scenes`, `show-all-devices` | API token, location ID | One press sends one command. A lost answer is reported and never sent again. |
| rescuetime-focus-session-trigger | eight commands | RescueTime API key | Starts and ends focus sessions, shows the feeds, logs highlights and offline time, each sent once. |
| lego-bricks | `colors`, `minifigs`, `sets`, `parts`, `latest-sets` | Rebrickable API key | |
| espn | `index` | none | 17 feeds; the last choice is remembered. |
| macstories | `browse-articles` | none | |
| ars-technica | `index` | none | |
| thesvg | `search-icons`, `search-flags`, `search-ui-icons`, `copy-icon` | none | Copies SVG, JSX, data URI, CSS, HTML and links. Saving never replaces a file. |
| react-devtools | `react-devtools` | npm package `react-devtools` | Starts the Electron of the installed package with its `app.js`, as the command of the package does. |

## Services

- MLB allows individual, non-commercial, non-bulk use of its data. Its copyright note is shown with every game.
- The key for the player search of MLB is the public one that mlb.com gives to every browser.
- SmartThings makes new personal tokens valid for 24 hours only, so users need a new one often. The settings and the
  error page say so.
- homepage and mood store nothing outside this computer. For a bookmark without an icon, homepage asks Google for the
  icon of the site, as the original does, but never for names that exist only in the user's own network.

## Gaps

- smartthings-connector, rescuetime-focus-session-trigger, lego-bricks and homepage were tested only against local
  stand-ins, because they need an account or a server. SmartThings, RescueTime and Rebrickable did answer a live
  request without a key, by asking for one.
- react-devtools was not started for real; the tests check which program would be started with which file. The notice
  about a new version of the npm package is left out.
- mlb-scores: the heading of a game shows the names of the teams without their small logos.
- rescuetime-focus-session-trigger: the launcher does not show today's numbers beside the command. The setting
  `duration` of `startFocusTime` is gone, because the original never read it; `defaultFocusDuration` is the one that counts.
- mood: the tool for Raycast AI is left out.
- thesvg: there is no "Show in Finder" after saving; the notice names the file and the folder. On the page of a UI
  icon the preview is gray, because a text cannot hold one picture for bright and one for dark windows.
- Forms do not keep drafts after the window is closed.
- smartthings-connector shows the state of at most 200 lights; each light costs one request.
