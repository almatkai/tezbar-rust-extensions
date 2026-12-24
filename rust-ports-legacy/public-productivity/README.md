# Wave 11 public productivity ports

These native Rust workers cover all eight ordinary commands of the pinned Raycast Store releases. Each package records the exact Store ID, source commit, command modes, and original asset hashes in its source pin.

| Queue row | Commands | Setup |
| --- | --- | --- |
| 265 · Wolfram Alpha | Query Wolfram Alpha | Enter a Wolfram Alpha App ID with Simple API access in Extension Settings. The command displays the result image and can also open the query in the browser. |
| 374 · Cal.com | Share Meeting Link, View Bookings, View Availability, Out of Office, Create Out of Office | Enter a Cal.com API key and select the account region. The command can copy public or single-use meeting links, respond to bookings, edit schedule hours and overrides, and manage out-of-office entries. Use Save Draft on This Device to persist an unfinished entry. |
| 348 · GitHub Gist | Search Gists, Create Gist | Enter a GitHub personal access token with Gist permission. Browse personal, starred, and public gists, preview and copy or paste file content, and create, edit, star, unstar, or delete gists. Create Gist uses selected text with clipboard fallback. |

The Gist worker uses a personal access token instead of Raycast's OAuth client. It supports up to three files per creation and up to 100,000 bytes of text in total. Truncated files can be opened in the browser. Ray.so, snippet, and quicklink actions are absent. The Cal.com port implements the five ordinary commands. Raycast AI Tool exports are outside that scope. The out-of-office form saves drafts explicitly and restores them only for the same account and region.

GitHub and Cal.com writes show the account, target, and proposed change before requesting native confirmation. Each review action can be used once, even after a canceled dialog. The worker verifies the authenticated account and re-reads an existing target before dispatch. Provider calls use fixed HTTPS origins, avoid redirects and retries, and keep credentials out of error messages.

## Verification

The Apple Silicon suite uses synthetic credentials, loopback HTTP and synthetic host effects. It exercises each command, successful request shapes, canceled confirmation, replay, changed account and target, and Cal.com draft recovery across worker restarts. Released Tezbar beta.24 imports run in disposable profiles. Live service calls and interactive desktop behavior remain unverified.

[Fixture receipt](evidence/fixture.json) · [Fixture import receipt](evidence/beta24-fixture-import.json) · [Production import receipt](evidence/beta24-production-import.json) · [ZIP checksums](packages/SHA256SUMS)

Use the ZIPs in `parent-acceptance/packages/production` for installation. The [current import receipt](parent-acceptance/evidence/beta24-production-import.json) and [fixture report](parent-acceptance/evidence/fixture.json) cover the beta.24 form submission fix. A reproducible verification run also creates loopback-only packages in `packages/fixture`.

Run these commands from a disposable copy of this lane on Apple Silicon.

```sh
sh tests/mac-cargo.sh
sh tests/verify-macos.sh /absolute/path/to/beta.24/Tezbar.app/Contents/MacOS/tezbar \
    /absolute/path/to/Tezbar/rust-ports-wave1/queue.csv \
    /absolute/path/to/Tezbar/rust-ports-wave1/parent-validation
```

The build wrapper runs Rust 1.98.1 offline with the lockfile, one Cargo job and the shared `/tmp/tezbar-300-cargo` target under `flock`. The toolchain reported a missing `libLLVM.dylib` during debug stripping and still produced runnable arm64 workers. Run `python3 tests/check_archives.py` to check the retained ZIPs against the import receipts and executable hashes.
