# Steam

The four pinned commands search the Steam Store, list a player’s owned games, show live and weekly charts, and search Steam Community profiles. The native package uses Steam’s first-party endpoints. [Pinned Store source](source-pin.json)

My Games requires a user-owned Steam Web API key and a Steam ID, profile URL, or custom URL name in the extension settings. Library visibility is controlled by Steam. The key also lets Search Users retrieve profile summaries. Store searches, charts, and Steam Community’s anonymous search work without a key. Launching an owned game uses the installed Steam client. [Steam Web API key](https://steamcommunity.com/dev/apikey) · [Steamworks owned games documentation](https://partner.steamgames.com/doc/webapi/iplayerservice?language=english)

Games use the US English storefront results and offer details, active-player counts, and direct store links. My Games offers local pinning. Recently Viewed, Recently Added and Recently Played landing sections, the full local Store index, extended historical charts, and Raycast AI tools remain outside this port. Store search category filters apply when Steam returns a recognized app type. Library results filter locally and display up to 150 matching entries at a time.

Run `cargo test --offline --locked -j1`, build with `--features fixture-network`, and run `python test_protocol.py target/debug/tezbar-steam.exe` for the four-command synthetic suite. Build without fixture features for installation. The process suite offers `--live` for public Store and chart checks. Authentication with a real Steam account, launching the installed Steam client, and macOS execution remain unverified.
