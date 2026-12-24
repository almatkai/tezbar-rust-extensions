# Wave 11 search and music ports for Tezbar beta.24

All 13 pinned ordinary commands passed the protocol 1 fixture suite on Apple Silicon. The released Tezbar 0.3.0-beta.24 executable imported all three default-feature ZIPs into fresh profiles and verified the installed executables and command IDs. The fixtures used disposable profiles, synthetic host effects and loopback HTTP responses.

| Store row | Passed | Gaps |
| --- | --- | --- |
| 309 Kagi Search | `index` runs autosuggestions, local history, browser and bang search, Kagi Search v1 results, and FastGPT answers with sources. Tests cover the two auth schemes, HTTP errors, and redirect isolation. | Live Kagi calls, account access, and Windows runtime remain unverified. |
| 247 YouTube Search | `index` runs autocomplete and opens query or navigation results. `searchSelectText` searches selected text with the opt-in clipboard fallback. Tests cover encoded queries, history across restarts, and suggestion failure. | Live Google suggestions and desktop selection permissions remain unverified. |
| 372 I Don't Have Spotify | `search` converts a clipboard or typed link through a configured self-hosted service and shows per-platform open and copy actions. All nine no-view commands use adapter-specific API requests and copy successful results. | Live conversion remains unverified. The port opens audio previews in the browser. Upstream inline playback, cover art, and last-conversion cache are absent. |

[Exact Store and source pins](source-pins.json) · [Fixture receipt](fixture-evidence.json) · [Beta.24 import receipt](beta24-macos-import.json) · [ZIP checksums](packages/SHA256SUMS)

## Credentials and endpoints

Enter your Kagi API key in the extension's settings for Search and FastGPT. If you leave it blank, suggestions and browser searches remain available. You can use your existing browser login or supply the optional Kagi session link for browser search. Search v1 uses Bearer auth and FastGPT uses Bot auth, both on fixed HTTPS endpoints at `kagi.com`. The fixture build accepts only a synthetic API key for loopback. Production workers omit the fixture origin. [Kagi API portal](https://help.kagi.com/kagi/api/overview.html) · [Search API](https://help.kagi.com/kagi/api/search.html) · [FastGPT](https://help.kagi.com/kagi/api/fastgpt.html)

YouTube Search follows the pinned source's keyless Google autocomplete workflow. Search Selected Text hides Tezbar before requesting the previous app's selection and restores it if selection or browser opening fails. [Pinned YouTube autocomplete source](https://github.com/raycast/extensions/blob/886cbd73fe377ad1d8f0c17083e6cd4c96748a33/extensions/youtube-search/src/utils/handleResults.ts)

I Don't Have Spotify requires a self-hosted instance with programmatic search enabled. Set its HTTPS URL in Extension Settings, or use an HTTP loopback address such as `http://127.0.0.1:3000` when the service runs on this computer. The public site offers browser conversion and shared links. Automatic clipboard conversion accepts recognized music-service hosts. Enter other sources directly in the search field. [Provider API and setup](https://github.com/sjdonado/idonthavespotify/blob/main/API.md#post-apisearch)

## Reproduce

Run the commands from a disposable copy of this lane on the Tailscale Apple Silicon host. The build wrapper uses the specified Rust 1.98.1 toolchain, the shared `/tmp/tezbar-300-cargo` target and its lock, and serial locked offline builds with debug info and incremental compilation disabled. The host toolchain reported that `rust-objcopy` could not load `libLLVM.dylib` when stripping. Cargo produced arm64 workers and all imports passed.

```sh
sh tests/mac-cargo.sh
python3 tests/test_protocol.py fixture-bin --queue /path/to/Tezbar/rust-ports-wave1/queue.csv
export PATH=/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin:$PATH
python3 tests/dependency-licenses.py
for slug in kagi-search youtube-search idonthavespotify; do
    cp -R licenses/. "$slug/licenses/"
done
python3 /path/to/Tezbar/rust-ports-wave1/parent-validation/verify-port-binaries.py \
    /tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar \
    beta24-macos-import.json --archive-dir packages \
    --port kagi-search production-bin/kagi-search \
    --port youtube-search production-bin/youtube-search \
    --port idonthavespotify production-bin/idonthavespotify
(cd packages && shasum -a 256 *.zip > SHA256SUMS)
```

Run `python3 tests/check_archives.py` against the retained ZIPs to verify file digests, Mach-O architecture, license files, archive manifests, receipt agreement and the absence of the fixture origin in production binaries.

Repository checks passed on Windows. `pnpm typecheck` exited successfully. `pnpm test` reported 750 passed and 3 skipped tests in 80 passed and 1 skipped files. The GPUI screens, browser effects and real account calls still await interactive verification.
