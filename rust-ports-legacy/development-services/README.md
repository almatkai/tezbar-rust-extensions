# Development services native ports

The three schema-3 extension projects use the Tezbar beta.24 process protocol and the pinned Rust SDK. [Source pins](source-pins.json) records the exact Store IDs, revisions, source manifest hashes, and command modes. The Model Context Protocol Registry manifest preserves its macOS Store platform metadata.

| Port | Native behavior | Remaining gaps |
| --- | --- | --- |
| Ollama AI | Verifies a configured Ollama server, lists installed and running models, shows model details, downloads and removes models, and unloads running models. Submits chat, rewrite, translation, summary, and clipboard-image requests. Stores model defaults, per-command overrides, and reusable text prompt templates. Offers explicit copy and paste actions. | Uses one configured endpoint at a time and keeps chat history in the current session. Responses display after generation. Website summarization uses supplied page text because beta.24 lacks Raycast's browser-tab bridge. Clipboard images have a 3 MB limit. Local templates replace the upstream custom-command Quick Link workflow. The MCP command opens documentation. Raycast model-provider and web-tool registrations are outside the native command port. |
| Home Assistant | Reads entities, attributes, connection status, services, and calendars from the configured server. Supports entity aliases and hiding, service calls with confirmation, and Assist conversations. All 12 tray commands expose status, refresh, and navigation. | Menus live for the Tezbar process and keep credentials in memory. Specialized controls use the foreground Services view or dashboard where applicable. Weather shows current state. Notifications use REST-visible entities and pending updates. Specialized forecast, websocket notification, and HACS workflows remain open. The calendar tray follows the first returned calendar. The configured instance is used directly. |
| Model Context Protocol Registry | Searches the public official registry, paginates with the registry cursor, reads metadata, and opens project documentation, repositories, or official listings through explicit actions. | Covers the official public registry. Community and Smithery catalogs and server installation, connection, and execution are outside this port. |

Configure the Home Assistant URL and an existing long-lived token through extension preferences. Ollama defaults to localhost on port 11434. The server command verifies an alternate URL. An optional Ollama bearer token applies only to the exact URL configured in preferences, with HTTPS required for a remote authenticated endpoint. Local JSON storage holds the Ollama URL, model defaults, templates, and Home Assistant entity display settings.

## Local verification on Windows

Run from this directory. Fixture executables enforce loopback provider URLs, and the JSONL driver checks the fixture marker before launching them. The driver mocks clipboard, browsing, dialogs, command launches, and tray effects.

    $env:CARGO_TARGET_DIR=(Resolve-Path ../../rust-ports-wave4/search-reference/target).Path
    cargo build --offline --locked -j1 --features fixture-network
    python tests/protocol.py "$env:CARGO_TARGET_DIR/debug"

Build the normal executables into the same target after running the tests.

    cargo build --offline --locked -j1

The JSONL suite exercises Windows binaries and the beta.24 wire interactions. macOS behavior and desktop import acceptance require separate verification.
