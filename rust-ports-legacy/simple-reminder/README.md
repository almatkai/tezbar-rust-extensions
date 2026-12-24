# Simple Reminder for Tezbar beta.24

Native Rust process extension (`com.tezbar.native.simple-reminder`, protocol 1, schema version 3) for queue row 336 from [source-pin.json](source-pin.json), targeting macOS-only pinned release parity.

## Pinned Commands

| Command | Mode | Launcher ID |
| --- | --- | --- |
| `index` (`Add Reminder`) | `view` | `extcmd:raycast.simple-reminder:index` |
| `reminderNotifications` (`Reminder System Notifications`) | `no-view` | `extcmd:raycast.simple-reminder:reminderNotifications` |
| `reminderMenuBar` (`Reminder Menu Bar`) | `menu-bar` | `extcmd:raycast.simple-reminder:reminderMenuBar` |

## Runtime behavior

- A root-scoped scheduler survives foreground session disposal. On `background.activate`, it acknowledges restoration before processing the store or making host service calls. The scheduler reasserts the durable worker lease and retries transient store, notification, and host acknowledgement errors after 15 seconds. It clears its tray and lease state after the corresponding host acknowledgement.
- The scheduler prepares the next recurrence before notifying. It commits the delivery and the updated schedule together after the host acknowledges the local notification. A file-write failure retries the commit in the live worker without resending the notification. Across worker crashes, local delivery is at least once. A crash between the host acknowledgement and the store commit can repeat an occurrence. A recurrence outside the supported calendar range delivers its due occurrence once and ends.
- Recurrences follow local calendar dates. Spring-forward gaps shift an occurrence forward while retaining its intended time for future dates. Fall-back ambiguity uses the earlier occurrence.
- The masked ntfy token stays in live worker memory after Tezbar supplies preferences. The extension scrubs legacy plaintext tokens from its own preferences file. After restart, a host command needs to supply credentials again for authenticated mobile delivery. The default ntfy host never receives bearer credentials. The client disables redirects and validates URL schemes and topic segments. Loopback HTTP is supported for synthetic fixtures.
- After a local delivery is committed, a separate worker sends each queued mobile push once, with a 10-second request timeout. Up to 16 pushes can wait while a request is in flight. New pushes are dropped if the queue is full, and exiting the extension discards queued and in-flight pushes. Local delivery and reminder actions proceed independently of mobile push failures.
- The tray uses flat sections, a bounded menu, copy actions, and a hide action. Reminder deletion uses a **Cancel / Remove** confirmation. Date parsing uses checked arithmetic and a 100-year limit, and each scheduler sleep is at most one hour.

## Apple Silicon verification

The 11 Rust tests and the executable protocol suite passed on Apple Silicon. The protocol suite used disposable profiles, synthetic host replies, and loopback HTTP. The released Tezbar 0.3.0-beta.24 imported the package into a fresh profile and verified all three installed commands. [Protocol suite](tests/check_protocol.py) · [Verified ZIP](packages/simple-reminder-aarch64-apple-darwin.zip) · [Import receipt](beta24-macos-import.json)
