# JWT Decoder

Native Rust port of the [pinned JWT Decoder extension](https://github.com/raycast/extensions/tree/5bcd41ff46cf8ad355e98f11bb7e716c6fdafc4b/extensions/jwt-decoder) for Tezbar beta.24. View Decoded JWT displays clipboard token data. Search Decoded JWT filters header and payload claims and can copy JSON or individual values. JWT Debugger edits the header and payload and signs or verifies a token locally.

The debugger supports HS256/384/512, RS256/384/512, PS256/384/512, ES256/384, and explicitly unsigned tokens. Signing and verification are form actions. The verification message covers the signature only. ES512, live re-signing while typing, remote JWKS, and persistent key profiles remain outside this port. Tokens and submitted keys are processed locally.

`cargo test --offline --locked -j1` checks token serialization, signatures, and invalid input. After building, `python test_protocol.py` tests all three command paths with synthetic tokens. Desktop clipboard delivery remains unverified.
