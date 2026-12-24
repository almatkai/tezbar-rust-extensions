# Design tools native candidates

Four standalone process packages for Tezbar beta.24 at `03cc540`. They use protocol 1 and the Rust SDK at `413d0cc6923023d14188315ba405b40b49f68fd1`. The [source pins](source-pins.json) identify the four queue entries. The [upstream manifests](reference/) record the command names, modes, and preference defaults used for the ports.

| Package | Commands | Native behavior |
| --- | --- | --- |
| ray.so | `create-a-snippet`, `generate-image` | Code form with theme, language, padding, background and dark mode. The no-view command reads selection. Both open the ray.so editor with the UTF-8 snippet encoded in the URL fragment. |
| Svgl | `index`, `request`, `setup-shadcn-registry` | Logo grid with category filtering, pinned and recent entries, pin order, and per-logo actions. Copies SVG source, files and URLs, including light, dark and wordmark variants. Copies React, Vue, Svelte, Angular and Astro components. Supports shadcn registry setup and install commands, and opens a prefilled GitHub logo-request form. |
| Tailwind CSS | `search-documentation`, `search-classes`, `search-colors`, `search-components` | Versioned docs from v0 through v4, all 145,382 pinned selectors, 286 Tailwind v4 color swatches, and 92 Tailwind UI links. Supports the pinned copy formats and primary-action preferences. |
| Ruler | `ruler` | Native Win32 and AppKit overlays adapted from the pinned source. Click-to-click or drag measurement, live line and coordinates, Shift angle snapping for the guide, Escape handling, and optional clipboard copy. |

## Build, stage and verify

From this directory, run the following on Windows x64 or Apple Silicon macOS.

```powershell
cargo build --offline --locked -j1
python package-candidates.py
python tests/test_protocol.py
```

The default Cargo profile disables debug symbols and incremental compilation. The packager emits per-target ZIPs and checksum manifests in [target/packages](target/packages/). On macOS it also compiles the Swift AppKit helper with `xcrun swiftc` and packages it beside the Rust executable. The ZIPs contain the package manifest, the native executable and the relevant licenses. The external checksum manifests use an example.invalid URL for local staging.

The JSONL proof checks pins and command modes, validates each ZIP member and executable checksum, extracts each package to an isolated install directory, and launches the extracted binary. It drives all ten commands through an emulated beta.24 host. HTTP uses numeric loopback fixtures and all clipboard, selection, URL, window, and pointer results are synthetic. The proof records the tested executable hashes in [validation](validation/).

## Behavior and verification limits

- Windows x64 and Apple Silicon have local builds, packaged-binary JSONL coverage, and beta.24 imports of the tested ZIPs. Native UI rendering, live service actions, and actual desktop clipboard and window effects still need verification.
- ray.so opens the upstream editor, where image export happens. When the configuration endpoint is unavailable, the form uses manifest themes, standard padding, and automatic language detection. Configure Default Settings opens Tezbar’s Extensions settings. The language picker starts at Auto-Detect each time. The port skips Raycast-specific theme previews and AI tools.
- Svgl uses the live catalog and the upstream SVGR endpoint for React generation. Each session fetches the catalog once. Category choices derive from that catalog. File copy uses beta.24’s typed file clipboard method. Malformed or off-domain asset URLs are omitted from copy actions. The port keeps the grid open after copying, defaults the package manager to pnpm, and skips the first-run package-manager prompt, Raycast AI tools, persisted request drafts, and Raycast-specific action shortcuts and animated toasts.
- Tailwind searches the pinned datasets offline. The component links keep the original Tailwind UI URLs, which can redirect in the browser. The port uses native primary actions and skips Raycast’s platform-specific action shortcuts.
- Ruler uses the pinned overlays’ line and coordinate controls. The pinned overlay sources do not implement a separate magnifier. The Apple Silicon overlay retains the original main-display scope and uses AppKit points. The Windows overlay uses the virtual screen and physical coordinates. The helper expires after 170 seconds. The synthetic proof checks measurement arithmetic, mode selection, cancellation, and clipboard dispatch. Actual pointer capture and display behavior require a desktop run.

## Upstream sources

- [ray.so extension at eb711e0](https://github.com/raycast/extensions/tree/eb711e05870440e012d06bfeb43fea8c0319b9c4/extensions/ray-so)
- [Svgl extension at c4e0f79](https://github.com/raycast/extensions/tree/c4e0f79975a011e16032382f2d1263f712f8b43c/extensions/svgl)
- [Tailwind CSS extension at c4e0f79](https://github.com/raycast/extensions/tree/c4e0f79975a011e16032382f2d1263f712f8b43c/extensions/tailwindcss)
- [Ruler overlay sources at 9eec094](https://github.com/raycast/extensions/tree/9eec094e87a21d26b55df98dc74e7c7ba5a718ce/extensions/ruler)

The Ruler overlay adaptations and Tailwind source data retain the [Raycast MIT license](licenses/raycast-MIT.txt). [prepare-data.py](prepare-data.py) regenerates the manifests and embedded data from the pins. For color data it verifies the distribution hashes in the pinned lockfile before loading [Tailwind CSS 4.2.2](licenses/tailwindcss-MIT.txt) and [Culori 4.0.2](licenses/culori-MIT.txt). These generators are only used to refresh the source data. The packages ship native binaries.
