# HTTP Status Codes

Native Rust extension for Tezbar 0.3.0-beta.24. The pinned [Raycast source](https://github.com/raycast/extensions/tree/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/http-status-codes) is Store ID `b081c457-37b4-48cb-8172-0ff2853c8ece`. It provides the original `index` command and `typeOfPerson` preference. The 63 status codes and descriptions come from [Node.js v22.14.0](https://github.com/nodejs/node/blob/v22.14.0/lib/_http_server.js).

Search by code or description, copy a code, or open its MDN reference. Select Cat or Dog in extension settings to show illustrations and copy a JPEG file to the clipboard. Illustrations require internet access. The default setting needs no credentials or network requests for lookups.

`cargo test --offline --locked -j1` exercises search, stale actions, the illustration download with local fixtures, and the real executable’s browser and clipboard requests against a simulated host. Live illustration availability, desktop rendering, and OS clipboard delivery still need interactive verification. Tezbar reports failed downloads as command errors.
