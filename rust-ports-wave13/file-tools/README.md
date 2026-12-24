# file-tools

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| everything-search | `search-everything`, `evy` | Everything and its `es.exe`; for `evy`, an Everything ETP server list in the settings | Windows only. Search, folder browser, copy, run as administrator after a question. |
| video-converter | `convert-video`, `quick-convert` | FFmpeg and ffprobe | Never overwrites. Cancelling, failing or closing removes the unfinished file. Originals are deleted only after a question and a checked result. |
| localsend | `send`, `discover-devices`, `send-files`, `send-media`, `send-text`, `send-clipboard`, `send-folder`, `receive`, `localsend-status` | None; Windows may ask to allow network access | Protocol v2.1 over HTTP or HTTPS. The server runs while Receive is open, or in the background if switched on in the tray menu. |
| app-icon-generator | `index` | None | Writes a new `<image>_icons` folder beside the image. |
| get-favicon | `copy`, `copy-url`, `download` | None | Only the host name goes to Google's favicon service. |

## LocalSend safety

- Quick Save is off by default: a transfer waits for Accept, for at most five minutes.
- A transfer may hold 500 files and 20 GB. Only the announced files are taken, from the same address, up to the
  announced size, and a checksum is compared when one was sent.
- File names are reduced to one plain name. Data goes to a temporary file first and never replaces a file.
- HTTPS peers must present the certificate they announced. This computer's own certificate and key are stored
  unencrypted in the extension's data folder.

## Gaps

- macOS is supported in the code of the last four extensions but was never built or run.
- Everything: tested with a stand-in for `es.exe`, not with the real one. "Use SDK" has no effect, because the SDK
  library cannot be bundled. `es.exe` is not downloaded automatically; the view shows the install command.
- Video: GIFs are made by FFmpeg itself instead of gifski, so "quality" sets the number of colours. Hardware
  encoding was not tested with a real encoder; without a usable one the processor is used and the view says so.
- LocalSend: tested between two of these extensions and scripted devices on 127.0.0.1, never with the LocalSend app
  or with real multicast. Discovery uses multicast only; a device it cannot find can be added by IP address.
- LocalSend over plain HTTP has no proof of identity. In the Favorites mode a favourite is therefore accepted without
  asking only from the address it was saved with. The network interface setting takes an IPv4 address, not a name.
- The app's file picker cannot choose folders, so output folders and the folder to send are typed. Send Folder is
  prefilled from the selection in File Explorer.
- Favicon and FFmpeg behaviour against real services: the favicon address was checked by hand twice; the tests use a
  local server. The FFmpeg format test runs only where FFmpeg is installed, as on this computer.
