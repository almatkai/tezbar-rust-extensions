# Developer reference Rust ports

These four independent Tezbar beta.24 process packages use the ordinary command IDs and modes from the [pinned Raycast manifests](source-pins.json). The native package IDs are `com.tezbar.native.<slug>`. All four source manifests declare macOS and Windows.

| Package | Commands | Implemented workflows |
| --- | --- | --- |
| Search npm Packages | `index`, `favorites` | Registry search, paged results, package and search history, persistent favorites, GitHub README reading, five package-manager copy actions, links for repository, homepage, changelog, Bundlephobia, Snyk and other package services |
| Vim Bro | `index` | Offline search by group, description and keys, clipboard formatting for Ex commands, persistent favorites filter |
| Can I Use | `index` | Offline technology search, per-browser support and release dates, Browserslist target status, project and environment selection, browser links |
| Hacker News | `frontpage` | Fifteen HNRSS feeds, remembered feed selection, local story filtering, ranking and counts, refresh, article and discussion links, clipboard copy |

## Windows build and tests

From this directory, use the existing search-reference target cache. The lockfile pins the shared Rust SDK and dependencies. The dev profile disables debug info and incremental compilation. The build script suppresses MSVC PDB output for these four executables.

```powershell
$env:CARGO_TARGET_DIR = (Resolve-Path ../../rust-ports-wave4/search-reference/target).Path
cargo build --offline --locked -j1
python tests/test_protocol.py "$env:CARGO_TARGET_DIR/debug"
```

The suite launches each binary with synthetic beta.24 JSONL traffic, temporary package data, fake browser and clipboard replies, and numeric-loopback HTTP fixtures. It checks all five command entry points, command and Store identities, searches, paging, navigation, preference changes, persistence across restarts, and stale and failed actions. The [Windows receipt](windows-binaries.json) records the tested executables and checksums. The `extension.json` files are schema-3 templates. ZIP import requires the target artifact inventory and executable checksum.

## Data and dependencies

- The process adapter uses [Tezbar Rust SDK](https://github.com/almatkai/tezbar-extension-sdk-rust/tree/413d0cc6923023d14188315ba405b40b49f68fd1). Favorites and history live under the host-provided extension data directory.
- npm uses the public npm Registry search API and GitHub README API. On GitHub HTTP 403, 404 or 429, the README view tries the default branch's raw `README.md`. Bundlephobia and Snyk are browser actions, matching the upstream command. GitHub is the supported provider for in-app READMEs. npm paging replaces the current page with the next one. Page size is capped at 50, history at 100, and favorites at 500. Raycast-local favorites and history are not imported.
- Vim Bro embeds the unmodified `src/commands.json` from the pinned extension. Its [MIT license](data/vim-commands-LICENSE) comes from the Raycast extensions repository at that commit. Raycast-local favorites are not imported.
- Can I Use embeds a compact export of [caniuse-lite 1.0.30001810](https://registry.npmjs.org/caniuse-lite/-/caniuse-lite-1.0.30001810.tgz) by Browserslist and the Can I Use contributors, with its [CC BY 4.0 license](data/caniuse-lite-LICENSE). The upstream npm lockfile pins the tarball integrity `sha512-TITQPUkaz+aVk5GL6NhOdwk1aEaNTSDPsGFWrTuhKGtjTF70jL/Oht2W4c6rXUe5fu7Ie19VIahAXHIIiWWNeg==`. [The exporter](data/export-caniuse.cjs) packs browser/version flags and omits per-version notes. The detail list shows the earliest reported support and links to the complete upstream feature matrix. `oxc-browserslist` 2.0.0 resolves queries and reads project configs in Rust. Its query dataset is independently versioned, so targets absent from the pinned support data appear as unknown. JavaScript Browserslist plugin behavior is outside the port.
- Hacker News uses [HNRSS](https://hnrss.github.io/) and caches feeds for five minutes per session. When a `count=30` request fails, it retries the same public feed at the default count. The Readwise Reader write action and Raycast AI tool `get-stories` are outside the port. The ordinary `frontpage` command retains all upstream feed choices.

Verification covers Windows executables and the process contract. Published ZIPs, beta.24 desktop interaction and macOS execution remain unverified in this directory.
