# macOS desktop extensions for Tezbar beta.24

| Extension | Verified launcher workflow | Requirement on a Mac |
| --- | --- | --- |
| DevUtils | All 41 command URLs and the missing-app response | DevUtils installed |
| Shottr | All 14 capture routes, delay validation, window hiding, and the missing-app response | Shottr installed with the relevant macOS permissions |
| Toggle Menu Bar | All four settings, alternating settings, refresh, and invalid inputs | The macOS SkyLight calls need desktop acceptance |

The three production ZIPs passed the released beta.24 importer on Apple Silicon. The Rust tests and executable fixtures passed with mocked app discovery and handoffs. The fixtures used an inert menu-bar adapter and did not capture the screen or change system settings. The toolchain reported a post-link stripping warning. All three default binaries imported successfully. [Source pins](source-pins.json) · [Apple Silicon receipt](beta24-macos-import.json)

File Manager still needs a review fix. Its pending-action identity must remain bound to the listed entry before its rename and Trash actions can qualify.
