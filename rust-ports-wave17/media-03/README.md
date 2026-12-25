# Media 03

Rust ports of nine extensions for Threads, sounds, films, music tags, designs and links. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `threads` | `feed`, `activity`, `search`, `view-insights`, `view-profile`, `quick-follow`, `quick-thread`, `new-thread`, `download-thread-media`, `analytics`, `analytics-menu-bar`, `giveaway` | An own Threads access token for `analytics`, `analytics-menu-bar` and `giveaway`; nothing for the others | Opens pages, prepares posts, saves the media of public posts, shows the numbers of the account and draws winners from the replies to a post. |
| `freesound` | `search-sound` | Freesound API key | Search, details, previews and profiles. |
| `radarr` | `search-movies`, `upcoming-releases`, `download-queue`, `movie-library`, `missing-movies`, `unmonitored-movies`, `instance-status` | Address and API key of one or two Radarr servers | The queue refreshes every five seconds while something downloads. |
| `prowlarr` | `search` | Address and API key of a Prowlarr server | Sends a result to the download client of the server or copies its address. |
| `meta-music` | `manage-id3-tags` | None | Reads and writes the tags of MP3, FLAC, M4A, Ogg, Opus, WAV, AIFF and other files. |
| `zoxide-git-projects` | `find` | [zoxide](https://github.com/ajeetdsouza/zoxide) and an application for the projects | Lists the folders of zoxide that hold a Git repository. |
| `canva` | `designs` | Client ID and secret of an own Canva integration, then a sign-in in the browser | Lists designs and opens them. |
| `gh-pic` | `index` | GitHub token, repository, owner and mail address | Uploads the picture on the clipboard and gives its public address. |
| `re-mind` | `view-re-mind` | None | A grid of design links by category. It has no reminders, in spite of its name. |

## Behaviour worth knowing

- `threads` never publishes anything. `quick-thread` and `new-thread` show the text, ask, and then open the
  page of Threads with it. The user publishes it there.
- `radarr` asks before it removes a download and says that the files downloaded so far are deleted. It has no
  command that deletes a film from the library; the original has none either.
- `gh-pic` names the repository and path and asks before each upload. An upload is sent once and never repeated
  by itself.
- `meta-music` changes a copy beside the file, reads its tags back, and only then replaces the file. Only edited
  fields are written.
- `download-thread-media` never replaces a file; a second one gets ` (1)` in its name.
- The Canva sign-in and the token of the Threads menu are encrypted for the current user on Windows (DPAPI) and
  kept in the login keychain on macOS. Tests check that no secret is in a view, a host call other than a copy
  the user asked for, or a readable file.
- The Threads menu is a tray item of Tezbar. It refreshes every 30 minutes and goes away with "Remove This Item".

## Canva integration

The integration needs the scope `design:meta:read` and the redirect address `http://127.0.0.1:3917/canva`.
Nothing listens there: after the consent the browser shows a page that does not load, and the user copies its
address into the command.

## Gaps

- All ports were tested with a fixture server and made-up files only. Never tried: a real Threads token, Freesound
  key, Radarr or Prowlarr server, Canva integration, or a GitHub upload. Try them before release.
- `threads`: `download-thread-media` asks for the page of a post under the name of a search engine, as the original
  does, because other visitors get a page without media. Threads may stop this at any time.
- `threads`: the conversion to JPEG or PNG works on macOS only, as in the original.
- `threads`: the settings "Debug Logging" and "Strict Redaction" of the original are left out, because the port writes
  no logs.
- `threads`: `analytics` shows the numbers of the newest 25 posts. A draw is refused when a post has more replies
  than 100 pages.
- `gh-pic`: the app does not say which file was copied. A copied picture file is therefore taken from the selection
  in Finder or File Explorer, and only when it is the only selected file. Copied pictures and screenshots work
  without that.
- `gh-pic`: the address works only for a public repository.
- `meta-music`: writing was tested with small MP3, FLAC and WAV files. M4A, Ogg, Opus, AIFF and the others go through
  the same library but were not tried.
- `meta-music`: a selected file that is no audio file is ignored. Files that are still in the cloud are listed
  without their tags.
- `freesound`: previews of up to 8 MB can be played; that is the limit of the app.
- `prowlarr` and `radarr`: links and addresses may use http, because these servers usually run in the home network.
