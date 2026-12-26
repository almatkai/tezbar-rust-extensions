# developer-tools-09

Ten Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-09`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `android-versions` | `search-android-version` | None | |
| `big-o` | `big-o` | None | |
| `envoyer` | `index` | API key; starting deployments needs the scope `deployments:create` | A deployment asks first and is sent once. |
| `moco` | `moco`, `moco_today`, `moco_menu_bar`, `start_timer`, `edit_timer`, `menu_bar_tools` | API key and the name of your account | Deleting asks first. Changing the time of a running timer stops it, saves, and starts it again, also when saving fails. |
| `neon` | `list-api-keys`, `list-projects` | API key | Deleting a project, revoking a key and turning on logical replication ask first. A new API key goes to the clipboard and is neither shown nor stored. |
| `oss-browser` | `oss-manager` | Region, access key and bucket | Requests are signed with version 4 of the OSS signature. Nothing is replaced or deleted without asking, here or in the bucket. |
| `pm2` | `main`, `api` | A running PM2 daemon; Node.js with PM2 for the example process | Talks to the daemon's own socket. Stopping and deleting ask first. |
| `position-size-calculator` | `index` | None; capital and risk are in the settings | Calculates with exact decimals. |
| `rhttp` | `index` | None | A request is sent once. Secret variables are encrypted on disk and hidden in lists and history. |
| `virtualbox-power-switch` | `index` | VirtualBox | Turning off and deleting name the machine and ask. Deleting says that the virtual disks go too. |

Nothing was dropped, and all ten are offered on macOS and Windows.

## How it was tested

The protocol tests use temporary folders and a small local server in place of Envoyer, Neon, MOCO,
OSS and the servers that `rhttp` calls. PM2's daemon is a socket of the test, and `VBoxManage` and
Node.js are scripts that write down their arguments. The test build cannot reach the real services.

- **OSS signatures** match two test cases of Alibaba's own SDK. The test server also works out the
  signature of every request again.
- **The position size calculator** is compared with results of the original's code, run with Node.js.

## Gaps

- **Never tried for real:** an account at Envoyer, Neon, MOCO or Alibaba Cloud, a real PM2 daemon,
  and a real VirtualBox. It is not known whether a personal Neon key needs an organisation for the
  list of projects.
- **`pm2`**
  - The daemon is not started. Tezbar ends the processes of an extension, so a fresh daemon would end
    with the command and take its processes along. The list explains how to start it.
  - `api` lets other extensions start processes. Tezbar does not hand over what they send, so the
    command only explains that.
  - The setting for Raycast's built-in Node.js is left out.
- **`moco`**
  - The menu has no right-click. Those actions are in the window of `menu_bar_tools`.
  - The icon does not change. A running timer shows as "▶" in the title, which on Windows is only in
    the tooltip.
- **`oss-browser`**
  - Objects whose names have a part `.` or `..` are listed but cannot be opened, changed or deleted.
  - A file is uploaded in one piece, up to 5 GB.
- **`rhttp`**
  - The original has no scripts, so there was no JavaScript to leave out.
  - Only a GET follows a redirect to another server, without the headers of the request.
  - Up to 5 MB of an answer are read, and the history keeps 200 KB of it. Brotli is not asked for.
  - A secret typed straight into a request is saved as typed. Only secret variables are protected.
  - Turning the certificate check off is tested only up to what is shown, because the test server has
    no certificate.
- **`position-size-calculator`**: some results differ from the original in the last digit or by one
  share, where the original's binary fractions are off.
- **`android-versions`**: the version logos are not included.
