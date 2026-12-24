# windows-system

Ten extensions for displays, sound, desktops, screenshots and printers. Check them with
`python rust-ports-wave15/tools/verify.py windows-system` from the repository root.

| Extension | Commands | Platforms | Setup | Notes |
|---|---|---|---|---|
| hdr-toggle | `toggle-hdr`, `toggle-hdr-1` to `-4` | Windows | None. Assign monitors to the four shortcuts in `toggle-hdr`. | Reads the state again after switching and says so when Windows did not change it. |
| blackr | `blackr` | Windows | Time in seconds, 10 to 600. | Starts a second copy of itself with `--overlay`, which closes by Esc, Exit or time. |
| system-status | `system-status` | Windows | None | The clock moves every second; the rest is read every 15 seconds. |
| lemniscate-system-monitor | `show-information` | macOS, Windows | None | Copies of one program count as one. Ending a program asks first and checks the start time, so a reused number is not hit. |
| printer-status | `xerox` | macOS, Windows | Address of the printer; a port may follow a colon. | SNMP version 2c, then 1. It only reads. |
| media-switcher | `switch-media` | Windows | None | Uses the media sessions of Windows. |
| flameshot | `capture-screen`, `capture-selection`, `capture-all-screens` | macOS, Windows | Flameshot and a folder for the pictures. | The countdown notice is removed before the picture is taken. |
| sharex | `browse-library` and ten tools | Windows | ShareX | Deleting moves to the Recycle Bin after a question. `clipboard-upload` asks before it uploads. |
| tuneblade | `control-device` | macOS, Windows | TuneBlade with remote control turned on. | Finds TuneBlade with mDNS, then uses its HTTP interface. |
| virtual-desktop-manager | 35 commands | Windows | None; AutoHotkey is not needed. | Shortcuts are handled by a second copy of the program, started with `--shortcuts`. |

## Testing

Everything that changes the computer goes through `src/launch.rs` or a `system` module. Builds with
`fixture-network` replace both with a recorder that works on a JSON file (`src/fixture.rs`). Tests of
the Windows-only extensions are skipped on other systems.

The production builds were also run once on Windows 10 build 19045, only to read: system-status,
show-information, get-desktop-count and get-current-desktop gave values. toggle-hdr and switch-media
opened, but this computer had no HDR monitor and no media session to list.

## Gaps

- For safety these were never run for real, only against the recorder: switching HDR, the black
  screen, media control and volume, ending programs, all changes to desktops and windows, the shortcut program, and
  the Recycle Bin.
- Flameshot, ShareX and TuneBlade were not available. Their switches, output and web interface follow
  the original extensions. The printer code was tested with a pretend SNMP printer, not a real one.
- blackr runs on Windows only; the original also covered macOS.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- Virtual desktops use undocumented Windows interfaces that differ between versions. This computer
  has Windows 10 build 19045; the code for Windows 11 is untested.
- The standard shortcuts of virtual-desktop-manager take F1 to F3 and the number pad from all programs
  while the shortcut program runs, as in the original. They can be changed or turned off.
- The ShareX library shows an icon for videos and for pictures after the first 120.
- TuneBlade is searched for on the default network connection only.
