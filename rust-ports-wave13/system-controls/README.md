# system-controls

Five extensions that act on the computer itself.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Brightness Control | `up`, `down`, `set-brightness`, `max-brightness`, `min-brightness` | Windows: none, but an external monitor needs DDC/CI on. macOS: Lunar and its CLI | Windows changes every display that answers: WMI for a laptop panel, DDC/CI for monitors. macOS changes the display under the pointer. |
| WiFi Password Reveal | `index` | None. Windows may want administrator rights for some networks | A password is read when you ask for it and is not kept. |
| Single Disk Eject | `index` | None | Confirms first. Volumes on the system disk are never listed. |
| Port Manager | `index`, `kill-port` | None. Windows only | Confirms first. Lists TCP listeners and UDP ports. |
| PowerToys Tool Runner | 15, one per tool | PowerToys, with the tool turned on. Windows only | Signals the event the tool waits for. `awake` opens its settings page. |

## Safety

- With the `fixture-network` feature the system calls go to a JSON file (`src/fixture.rs`), and
  the code for the real system is not compiled. Without the feature it is the other way round.
- Stopping a process checks that the port, name and start time are still those the user agreed
  to. The start time is checked again through the handle that ends the process. Windows'
  own processes and those Windows marks as critical are refused.
- Ejecting lists the disks again after the confirmation and stops if anything changed. A USB
  enclosure is ejected only if it holds no other disk.

## Differences from the original

- Brightness levels are percentages of each display's range, not raw monitor values.
- Lunar is not installed automatically; the message says how to get it.
- `kill-port` stops every program that listens on the TCP port, after one confirmation. Text
  such as `80.5` is an error, not port 805.
- External disks that Windows calls "fixed", such as USB SSDs, are offered too.

## Gaps

- No real brightness change, eject, process stop, Wi-Fi password or PowerToys tool was tried on
  this computer. The protocol tests cover those actions on a synthetic computer.
- Five unit tests ask the real Windows something without changing it: the port tables and
  process list, the drives, how many Wi-Fi networks are saved (no keys), whether PowerToys is
  there, and an event that the test creates itself. A test that only read the displays passed
  once and was then taken out; it did not record whether any display answered.
- PowerToys is not installed here. The event names come from the original extension.
- The macOS code is not built or tested on macOS; only its parsing is tested, on Windows.
- The "Mounted Disks" widget of the original is not ported. Tezbar has no such widgets.
- A program started as administrator can be stopped only when Tezbar is, too.
