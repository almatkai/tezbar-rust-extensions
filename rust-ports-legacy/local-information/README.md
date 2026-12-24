# Local information Rust ports

Standalone process packages for Tezbar 0.3.0-beta.24 at `03cc540`. The manifest templates preserve upstream command names and modes. The queue ranks, Store UUIDs, URLs, source commits, and upstream manifest hashes are recorded in [source-pins.json](source-pins.json).

| Package | Behavior |
| --- | --- |
| Modify Hash | Modify and restore one exact media marker per execution. Each batch starts with explicitly entered paths or a Finder or Explorer selection preview. ZIP commands create and extract unencrypted Stored or Deflate archives. The port rejects passwords, unsafe archive members, and path conflicts. Atomic file replacement can change inode identity and does not preserve ACLs, extended attributes, or hard-link aliases. |
| MyIP | Show and copy public IPv4 and IPv6 and local addresses. Look up a selected public address through ipapi.co. The macOS menu bar supports copying, choosing a displayed address, refreshing, and removing the item. While active, it checks local addresses every 30 seconds and refreshes public addresses when those change or the cache ages out. The selection lasts for the process lifetime. The upstream Torrent History, named adapter picker, and durable menu bar restoration are outside this port. |
| Installed Extensions | The `index` command reads the current Tezbar profile's installed-extension index. Filter and sort entries, refresh, copy individual items or a formatted list, open known Raycast Store pages, or open Tezbar Extensions settings. Recency uses installation time when update time is absent. Manually dropped packages outside the index and other app profiles are outside its scope. |
| Quit Applications | The macOS `index` command lists running GUI apps, supports filtering and exclusions, and asks Tezbar for confirmation before graceful quit, restart, or optional bulk quit. Restart waits for the original instance to exit. Finder, Tezbar, background services, and system components under `/System/Library` are excluded. The command requires a GUI session and respects macOS controls and app save dialogs. Quicklinks and forced termination are outside its scope. |

The fake host grants a network-interface fixture method via a fixture payload on the SDK's read-only `host.apps.list` wire method. The manifests omit these grants. The production MyIP command uses the OS interface list and sends public address requests to ipify. Location lookup sends the selected public address to ipapi.co when invoked.

## Local verification

From this directory with the repository’s Rust toolchain and cached dependencies:

```powershell
cargo build --offline --locked -j1
cargo test --offline --locked -j1
python tests/test_protocol.py
```

The default dev profile strips executable symbols and disables debug information and incremental compilation. Windows linking also disables PDB generation and incremental linking. The JSONL suite launches the standalone binaries under disposable paths. It tests Installed Extensions with a profile index fixture and tests Quit Applications on macOS with a disposable GUI app compiled by the command-line tools. The macOS test needs access to a logged-in desktop session. MyIP uses numeric loopback HTTP fixtures.

The four manifests are source package templates. Completing their artifact and file checksum inventories and importing in Tezbar are separate verification steps.

Modify Hash rechecks the source before replacing it and asks the OS to publish new archives without overwriting. On Windows the destination path for the rename is resolved from its open directory handle. Concurrent external renames of that directory or edits to the selected files are unsupported.
