# URL Shortener

Native port of the [pinned URL Shortener extension](https://github.com/raycast/extensions/tree/886cbd73fe377ad1d8f0c17083e6cd4c96748a33/extensions/url-shortener) for Tezbar beta.24. **Shorten URL Using Selected Text** sends the selected HTTP or HTTPS URL to the chosen provider, then pastes or copies the short link. **Shorten URL Using Argument** always copies the result. It keeps the upstream TinyURL and v.gd choices and supports both Windows and macOS.

The automated tests send synthetic URLs to a loopback server and simulate the clipboard. To reproduce, build with `cargo build --offline --locked -j1 --features fixture-network` and run `python test_protocol.py <binary-path>`. Build again without the fixture feature for installation. Live provider availability and actual OS paste delivery require separate verification.
