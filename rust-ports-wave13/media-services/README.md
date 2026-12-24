# media-services

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| youtube | `search-videos`, `search-channel`, `popular-videos`, `search-live`, `quick-search`, `search-selected-text` | `apikey` for YouTube Data API v3. The last two commands need no key. | 50 results per page, up to 150. A spent quota is explained. Answers are reused for ten minutes, because a search costs 100 of 10,000 daily units. The key is sent in a header. |
| twitch | `index`, `game`, `following`, `live` | `clientId` and `authorization` from an application at dev.twitch.tv; followed channels need `user:read:follows`. Streamlink is optional. | `live` puts the live channels in the tray, refreshes every ten minutes and returns after a restart. |
| metube | `clipboard-to-metube`, `add-to-metube` | A running MeTube server; its address in `metubeUrl`. | Plain http and a path behind a proxy both work. "Added" means the server accepted the link, not that the download is finished. |
| lastfm | `menubar`, `now-playing`, `combined`, `songs`, `recent`, `artists`, `albums` | `apikey` and `username`; `apiSecret` to love songs. | Last.fm requires the key in the address, so errors never show one. `now-playing` checks for a new song every 20 seconds, the tray every 30. |
| soundboard | `index`, `favorite1` to `favorite10` | None | Plays the user's own MP3 files. No sounds are bundled. |

Twitch and Last.fm trays have to work after a restart, when Tezbar does not hand over the settings.
They keep a copy of the sign-in protected by Windows DPAPI (macOS: Keychain), and so does the
Last.fm connection for loving songs. Removing the tray menu or disconnecting deletes the copy.

## Gaps

- **Twitch sign-in:** the Store version signs in through Raycast's own service. This one needs the
  Client ID and token that the Store version calls deprecated. An expired token has to be replaced
  by hand.
- **Streamlink** closes when Tezbar quits, because Tezbar ends everything an extension started.
- **Tray settings:** after changing settings, run `live` or `menubar` again.
- **Last.fm tray icon:** Tezbar accepts only icons from the package, so `menubarIcon` set to Album
  Art also shows the Last.fm icon. Windows shows no text beside a tray icon; the song is in the
  tooltip and the menu.
- **Sounds:** Tezbar plays MP3 only, up to 8 MB. Other formats are refused with an explanation.
- **Sounds stop with their command:** the app ends a sound when its command closes. Closing Sounds
  stops the sound, and only one sound plays there at a time. A favourite keeps its command open
  until the sound ends and is cut after 290 seconds.
- **YouTube, most viewed:** sorts the results loaded so far, not all of YouTube.
- **IINA** is offered on macOS only and was not tested.
- **macOS:** the code handles it, but it was not built or run there.
- **Real services and app:** tests use a local server with synthetic answers, a fake Streamlink and
  silent MP3 data. No real account, key, server or sound device was used, and the screens were not
  checked by eye in the running app.
