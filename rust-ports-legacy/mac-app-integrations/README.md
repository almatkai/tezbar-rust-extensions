# Wave 11 macOS app integrations

The packages run as Tezbar schema 3 Rust processes. The source pins record the queue rows, Raycast commit hashes, command modes and original asset hashes. Each package includes the pinned icon, license and author notice.

| Queue row | Package | Native workflow | Parity gaps |
| --- | --- | --- | --- |
| 286 | TablePlus | Search grouped connections and filter by driver. Open a saved connection in a window or, on supported builds, in a tab. The macOS status menu exposes both open actions. | The alternate action is a separate menu item. Raycast menu shortcuts, custom group icons and AI tools are absent. |
| 297 | Numi | Evaluate a launch argument or search query with numi-cli, or use the legacy loopback API when selected. Reuse, copy, paste, delete or clear settled queries in Tezbar history. | Raycast history migration and the Raycast AI tool are absent. The backend is checked when a query runs. |
| 321 | ColorSlurp | Open the magnifier, picker, palettes, contrast checker or settings through ColorSlurp URLs. Use ColorSlurp automation to list PRO recent colors and convert into the app's installed formats. | Clipboard feedback uses Tezbar's command result. Conversion and recent colors require macOS Automation access to ColorSlurp. |
| 257 | Superwhisper | Start recording, open app settings, select local modes, search transcript metadata and reveal the recording folder. Copy or paste the requested latest transcript variant. | History presents 50 matches per page and bounds the detail preview. Copy and paste use the full transcript. Raycast keyboard shortcuts are absent. |

The companion apps must be installed separately. Numi also supports a standalone numi-cli install.

## Verification

Run `python3 tests/verify_macos.py` on the Apple Silicon build machine. The suite uses an isolated HOME, disposable TablePlus plists and Superwhisper JSON, a disposable numi-cli executable and loopback server, and mock desktop effects. ColorSlurp fixture builds execute the real JavaScript for Automation script in osascript with a mock app object. Default builds cover the URL commands and the views' missing-app path. The suite does not activate the real companion apps.

The verifier calls the released beta.24 import CLI with fresh profiles and checks the installed executable hashes and command metadata. The verification directory contains the production ZIPs, import receipt, build and protocol logs, and SHA-256 sums.

TablePlus was rebuilt after correcting its Extension Settings request. The [current TablePlus ZIP](tableplus/verification/packages/tableplus-aarch64-apple-darwin.zip) passed fixture and default JSONL checks and a fresh beta.24 import. [Current TablePlus receipt](tableplus/verification/beta24-macos-import.json)
