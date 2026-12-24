# URL Tools

Native port of the [pinned URL Tools extension](https://github.com/raycast/extensions/tree/eb711e05870440e012d06bfeb43fea8c0319b9c4/extensions/url-tools) for Tezbar beta.24. URL Encode and URL Decode read clipboard text and write the transformed text back. The commands use URL component encoding, so literal plus signs remain plus signs when decoding. Invalid escapes and non-UTF-8 escape sequences return an error before any clipboard write.

`cargo test --offline --locked -j1` checks round trips and malformed input. After building, `python test_protocol.py` drives both commands against a simulated clipboard. The commands support text up to 1 MiB on Windows and macOS. Real OS clipboard behavior remains unverified.
