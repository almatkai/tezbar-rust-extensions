# One Thing and Time Tracking for Tezbar beta.24

- **One Thing** sets, shows, and removes a single macOS menu-bar item. A durable background lease restores the item after worker restart. The executable fixture delays a tray update while a competing session removes it and verifies that the final tray, lease, and saved text agree.
- **Time Tracking** verifies start, stop, edit, summary, import, and export against disposable state and CSV files. Stale actions cannot modify another session’s current timer. The list shows up to 200 matches. Searches, totals, and exports still use the full matching history or store, as applicable. Exports use a new filename and preserve existing files.

The Apple Silicon Rust tests, real-executable fixtures, and released beta.24 imports passed. Time Tracking also passed its executable fixture and beta.24 import on Windows x64. Interactive desktop rendering and live tray behavior remain unverified. [Source pins](source-pins.json) · [Protocol results](protocol-results.json) · [Apple Silicon import receipt](beta24-macos-import.json) · [Windows import receipt](beta24-windows-import.json)
