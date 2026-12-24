# Google Fonts, Iconify, TinyPNG, and Unsplash for Tezbar beta.24

Each directory contains a schema-3 manifest, the pinned Store icon, and the queue’s Store identity and source revision. The Cargo workspace builds four standalone process binaries. The destination for Windows packaging is the four executables in `target/windows-x64`.

| Extension | Ordinary commands |
| --- | --- |
| Google Fonts | `search-fonts` (view) |
| Iconify — Search Icons | `search-icons`, `view-icons` (view) |
| TinyPNG | `compressImages`, `compressImagesMultipleTimes`, `resizingImages` (no-view) |
| Unsplash | `images`, `collections`, `likes` (view) and `random` (no-view) |

## Google Fonts and Iconify

Google Fonts uses the family, category, and variant fields from all 1,428 records in the pinned `src/fonts.tsx`. Family search, category filtering, and snippet generation work offline. Preview images use the pinned source assets on GitHub. Variant selection preserves upright and italic rows at the same weight and copies a CSS API v2 HTML link or CSS import. [Pinned Google Fonts source](https://github.com/raycast/extensions/tree/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/google-fonts) · [Google Fonts CSS API](https://developers.google.com/fonts/docs/css2)

Iconify uses the public search API and browses collections from the upstream jsDelivr catalog. It supports SVG, SVG file, icon name, public URL, and data URI clipboard actions along with the upstream name formats and color preference. SVG export accepts basic drawing elements and local references. Color Picker cross-extension callbacks are unavailable. [Pinned Iconify source](https://github.com/raycast/extensions/tree/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/iconify) · [Iconify search API](https://iconify.design/docs/api/search.html)

## Provider keys

Enter them in the extension's settings; Tezbar keeps them as password settings.

| Setting | Value | Older entry that still works |
| --- | --- | --- |
| TinyPNG, API Key | API key from a Tinify developer account | `Tezbar TinyPNG API Key` |
| Unsplash, Access Key | Access key of an Unsplash developer app, for search and random photos | `Tezbar Unsplash Access Key` |
| Unsplash, User Token | User access token with the `read_user` permission, for Liked Images | `Tezbar Unsplash User Token` |

The setting comes first. Without one, the programs look for the older entry: a Generic Credential in Windows Credential Manager, or a password item with the account `tezbar` in the macOS login keychain. Builds with `fixture-network` never open either store; they take a stand-in from the environment.

## TinyPNG

Select PNG, JPEG, WebP, or AVIF files in Finder or File Explorer. The process accepts up to eight regular files per command and 20 MiB per file. The commands submit selected bytes to Tinify and consume the provider quota. Multiple-pass compression resubmits the previous output. Resize supports fit, scale, cover, and thumb. Successful output is committed atomically per file. By default, a single file gets a suffix next to the original. A batch uses the configured destination folder. The overwrite preference explicitly allows replacing input files. [Pinned TinyPNG source](https://github.com/raycast/extensions/tree/c4e0f79975a011e16032382f2d1263f712f8b43c/extensions/tinypng) · [Tinify API](https://tinypng.com/developers/reference)

## Unsplash

The process supports photo and collection search, orientation filtering, collection contents, and reading a signed-in account’s liked photos. Public views use the access key. Liked Images uses the user token. Browser OAuth setup, like and unlike writes, and automatic wallpaper rotation are unavailable. Set Random Wallpaper is manual and uses the configured collection IDs or the pinned defaults.

Explicit copy, download, and wallpaper actions report downloads to Unsplash. Downloads go under the extension’s data directory and are revealed through Tezbar. Wallpaper uses Windows’ all-display desktop setting or macOS System Events. macOS may require Automation permission. The Windows protocol fixture exercises the download and file staging for wallpaper without changing desktop settings. [Pinned Unsplash source](https://github.com/raycast/extensions/tree/886cbd73fe377ad1d8f0c17083e6cd4c96748a33/extensions/unsplash) · [Unsplash API](https://unsplash.com/documentation)

## Verification

From this lane, set `CARGO_INCREMENTAL=0` and use `cargo build --offline --locked -j1 --features fixture-network`. Run `python tests/protocol.py --bins target/debug`, then rebuild without `fixture-network` and run the same script with `--production-smoke`. An existing dependency target may be substituted using Cargo’s `--target-dir`. The fixture startup only accepts an explicitly configured IPv4 loopback origin. The production binaries ignore the fixture override.

The executable suite drives the beta.24 JSONL process protocol with isolated temporary directories, a loopback server, generated one-pixel PNGs, synthetic credential strings, and intercepted desktop calls. Publisher acceptance and installation evidence are tracked by the parent.
