# Native macOS launcher extensions for Tezbar beta.24

| Port | Implemented workflows |
| --- | --- |
| Screen Saver (250) | Start ScreenSaverEngine and report a launch failure. |
| Keyboard Maestro (266) | List and filter macro groups, find macros, run or edit a macro, enable or disable it, copy its UID, and refetch the list. |
| Drafts (298) | Create and capture drafts, use clipboard and selection text, open dictation, find drafts, actions, and workspaces, manage presets and favorites, and save Quicklinks. |
| Shortcuts Search (301) | Browse the public Hotkys catalog, search the current app or browser page, switch keymaps, save local favorites, copy the current bundle ID, and apply supported shortcuts on macOS. |

Drafts Quicklinks that take text collect it when the link is created because beta.24 stores static Quicklink URLs. Shortcuts Search covers the macOS public catalog and local favorites. The pinned upstream also offers Windows and Hotkys account sync for private shortcuts. [Source pins](source-pins.json)

Each port has a production Apple Silicon ZIP under `packages/` and a `beta24-macos-import.json` receipt beside its manifest. The fixture builds run the command workflows over JSONL with synthetic host replies, temporary files, and simulated native effects. The production builds exclude the fixture feature. The released beta.24 host imported the exact retained ZIPs in fresh profiles, and each installed worker reported its manifest's command list. Interactive rendering and real external apps remain unverified.

To repeat verification on Apple Silicon, run `python3 tests/verify_macos.py /path/to/beta.24/Tezbar.app/Contents/MacOS/tezbar --cargo /path/to/cargo`. Add `--port` with a package slug to verify one port independently.
