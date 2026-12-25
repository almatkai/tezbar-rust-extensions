# Applications 02

Rust ports of five extensions for media, icons, files and documentation. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `instagram-media-downloader` | `download-instagram-media`, `download-instagram-story`, `download-instagram-highlight-story` | None | Saves photos and videos of posts, reels, stories and highlights. Reads the page source the user copied, asks Instagram directly, or uses the public embed page. |
| `ffmpeg` | `index` | `ffmpeg` and `ffprobe` on PATH, in the usual folders, or named in `FFMPEG_PATH` and `FFPROBE_PATH` | Facts and previews of the files selected in Finder or File Explorer. Measures and changes loudness and peaks, trims silence, rotates videos, makes silent loops. |
| `react-icons` | `index` | None | Browses and searches the sets of `react-icons` 5. Copies or pastes names and imports, copies or saves SVG, keeps pins and recent icons. |
| `microsoft-onedrive` | `search-files`, `my-recent-files` | Application ID of an own, free app registration at Microsoft, entered in the command, then a sign-in with a code on Microsoft's website | OneDrive and followed SharePoint sites: browse, search, sort, open, download, upload, share, delete. |
| `laravel-livewire` | `index` | None | Searches the documentation menu of Livewire 1.x, 2.x and 3.x and opens the page. Kept for 24 hours. |

## Behaviour worth knowing

- No file is ever replaced. A second result gets ` (2)` in its name, and an unfinished file is removed when a
  job fails or is cancelled.
- Creating a share link and deleting a OneDrive file ask first.
- `ffmpeg` measures every file it made louder or quieter and shows the real values. AAC and other lossy
  formats can raise peaks while encoding, and the limiter cannot reach every target; both are said.
- `ffmpeg`: "Rotate Left" is a plain turn. The original also mirrors the picture.
- Downloads, uploads and edits run one at a time per open command and end when it is closed.
- The OneDrive sign-in is encrypted for the current user on Windows (DPAPI) and kept in the login keychain on
  macOS. Tests check that no token is in a view, a host call or a readable file.

## App registration for OneDrive

Without an application ID both commands show how to make one: for any organization and personal Microsoft
accounts, with public client flows allowed and the delegated Microsoft Graph permissions `User.Read`,
`Files.ReadWrite.All`, `Sites.Read.All` and `offline_access`. It needs neither a secret nor a redirect address.
Microsoft may ask for an Azure account first.

## Gaps

- `instagram-media-downloader`: Tezbar cannot read browser tabs. Stories, highlights and every post Instagram
  hides from visitors need the source of the page, copied by the user from a signed-in browser. "Browser Tab" in
  the settings therefore means the copied source. Without it only single public photos are likely to work: a
  direct request was refused (401) when tried.
- `instagram-media-downloader`: the finished port was tested with a fixture server only, not with live posts.
- `microsoft-onedrive`: never tried with a real account or a real app registration. Try both before release.
- `microsoft-onedrive`: there is no default application, so every user has to register one. A registration of
  Tezbar's own belongs into the constant `CLIENT` in `src/microsoft_onedrive/signin.rs`, which is empty now.
- `microsoft-onedrive`: the first 250 entries of a folder or search are listed. Recent files need a work or
  school account. No Quicklinks. Opening in Word, Excel or PowerPoint does not check that the app is installed.
- `ffmpeg`: the first 100 selected files are shown.
- `ffmpeg`: the edits were run with a real FFmpeg 8.1 on Windows. On macOS the tests used a stand-in, because the
  sandbox hides Homebrew.
- `react-icons`: an icon set needs the network the first time, then again after 30 days.
- `react-icons` and `laravel-livewire`: the finished ports were tested with a fixture server only.
- AI tools are not included.
