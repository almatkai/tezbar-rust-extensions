# Search MDN

Native Rust port of the [pinned Search MDN extension](https://github.com/raycast/extensions/tree/9eec094e87a21d26b55df98dc74e7c7ba5a718ce/extensions/search-mdn) for Tezbar beta.24. The `index` command searches the public MDN API in nine languages, opens or copies results, and renders article prose and browser compatibility. The command preferences set the initial language and primary action. No account or API key is required.

This port uses MDN’s rendered article JSON for the preview and fetches browser compatibility when a document is opened. The result list shows an excerpt. Interactive examples stay on the website. `cargo test --offline --locked -j1` covers provider response parsing and formatting. After compiling, `python test_live.py` tests the binary against public MDN endpoints and simulates host clipboard and browser actions. Desktop rendering and OS clipboard delivery remain unverified.
