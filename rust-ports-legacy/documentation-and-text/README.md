# Text and image utilities for Tezbar beta.24

| Extension | Verified workflow | Remaining gaps |
| --- | --- | --- |
| Dad Jokes | Fetch a random joke, request another, and copy the current joke. Superseded actions are rejected. | The upstream Raycast AI search tool is outside the launcher port. |
| Fancy Text | Convert selected or typed text, copy and paste, validate host replies, and persist pinned fonts. | Live selection and paste delivery remain unverified. |
| Placeholder | Generate a dimensioned URL, browse the image catalog, copy a uniquely staged image, and download without replacing existing files. The synthetic provider verifies that disallowed redirects never reach the clipboard. | Live Lorem Picsum and the desktop image renderer remain unverified. |

The compiled JSONL fixtures and released beta.24 imports passed on Apple Silicon and Windows x64. The Rust unit tests ran on Apple Silicon. Verification used synthetic host replies and local HTTP servers. [Store pins](source-pins.json) · [Executable fixture](tests/check_protocol.py) · [Apple Silicon import receipt](beta24-macos-import.json) · [Windows import receipt](beta24-windows-import.json)
