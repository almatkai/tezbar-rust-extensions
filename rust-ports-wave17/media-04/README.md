# Media 04

Rust ports of eight extensions for downloads, torrents, AI models, links, cloud sign-ins, pictures and rain radars. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `real-debrid-manager` | `new-download`, `new-download-from-clipboard`, `downloads`, `torrents`, `account-info` | Real-Debrid token | Sends links, magnet links and torrent files, chooses the files of a torrent, plays, copies and deletes. |
| `torr-manager` | `list`, `upload`, `jackett-parser`, `test-connection` | Address, login and password of a TorrServer, and a media player; for the search also the address and API key of a Jackett | Favorites are kept on this computer. |
| `replicate` | `replicate` | Replicate API token | Runs a model with a form made from its own inputs, follows the run, and keeps copies of the files. |
| `raycast-sink` | `listLink`, `createLink` | Address and site token of a Sink server | English and Chinese. |
| `redirect-trace` | `trace-redirects` | None | Shows each redirect, its headers and the final address without tracking. |
| `cloud-cli-login-statuses` | `check-cloud-cli-login-statuses` | The programs `aws`, `gcloud` and `az`; a missing one is shown as not installed | Only asks the programs. It never signs in or out. |
| `cloudinary` | `search`, `upload-clipboard`, `upload-url` | Cloud name, API key and API secret | Gives addresses in several sizes and shapes. |
| `rain-radars` | `search-rain-radars` | None | 24 places in the United States and New Zealand. |

## Behaviour worth knowing

- `replicate` says that Replicate charges for a run and asks before each one. A run is sent once and never repeated by
  itself. Files for a run are uploaded first; when that fails, the model is not run.
- `replicate` keeps the last inputs of a model, but no input that the model marks as a password. The token goes to the
  API only, not to the servers with the files. Addresses in a private network are not opened.
- Deleting (Real-Debrid, TorrServer, Sink) and uploading (Real-Debrid, TorrServer, Cloudinary, Replicate) ask first and
  are sent once. "Open in" of a search result in `torr-manager` hands the torrent to the server without a question, as
  the original does; the server is told not to save it.
- `redirect-trace` stops after the chosen number of redirects (at most 50), after 150 seconds, at a circle, and at an
  address outside http and https. It reads only the head of an answer and sends no cookies, names or passwords.
- `cloud-cli-login-statuses` looks at Google's application default credentials only for being there. The token is
  never shown or kept.
- `raycast-sink` sends all other fields of a link back when it is edited, because Sink clears what is left out. The
  list is kept on this computer until "Refresh List".

## Gaps

- All ports were tested with a fixture server and stand-in programs only. Never tried: a real Real-Debrid, Replicate or
  Cloudinary account, a TorrServer, Jackett or Sink server, or the real `aws`, `gcloud` and `az`. Try them before release.
- `raycast-link-lock` was dropped. It needs shrtcode, which is gone: `api.shrtco.de` and `app.shrtco.de` do not exist
  any more, and `shrtco.de` answers every address with the page of a domain reseller. `zlib-search` was dropped too.
- `replicate`: the AI parts of the original that use Raycast AI are left out. So are the
  settings for a default model, for popular models and for confirming a run, as every run asks. The list shows at most 400 models, and the predictions stop at 300.
- `rain-radars`: 22 of the 24 addresses in the original no longer work. The port uses the current ones of the same
  services. The app draws only the first picture of an animation, so the tiles show the newest single picture and the
  animation opens in the browser. For the four maps of Weather Underground that picture is taken from the animation.
- `cloudinary`: the app does not say which file was copied. A copied picture file is therefore taken from the selection
  in Finder or File Explorer, and only when it is the only selected file.
- `torr-manager`: Jackett takes its key only in the address. "Download Torrent File" therefore opens an address with
  the key in the browser. The command itself never shows this address.
- `torr-manager`: the search shows the 100 results with the most seeds. TorrServer and Jackett may use http, because
  they usually run in the home network.
- `raycast-sink`: messages about errors of the server are in English also when the language is Chinese. At most 10,000
  links are loaded and 200 are shown at once; the search looks through all of them.
- `raycast-sink`: the website icons come from unavatar.io, which therefore learns the domains of the links. The setting
  "Show Website Preview Icon" turns this off.
- `redirect-trace`: an address of more than 4096 characters can be copied but not opened.
