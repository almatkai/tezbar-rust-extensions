# Apple Maps Search

Native implementation of the [pinned Apple Maps Search extension](https://github.com/raycast/extensions/tree/3627d9b15ba4506ca8c8ac9d93c4585c5d2ec7ae/extensions/apple-maps-search) for Tezbar beta.24. Directions Home uses the configured home address. Directions To accepts a home, current, or custom starting point and can open or copy the route. Search Maps uses the launcher’s query argument. macOS uses the Maps URI scheme and Windows uses the Apple Maps website.

The home address is optional for searches and routes that use other starting locations. The extension passes addresses and searches to Apple Maps when you open them. It does not request location itself.

Run `cargo test --offline --locked -j1` and `cargo build --offline --locked -j1` from this directory, followed by `python test_protocol.py`. The process test checks all three commands with a simulated host. Actual desktop opening, browser location prompts, and OS clipboard delivery remain unverified.
