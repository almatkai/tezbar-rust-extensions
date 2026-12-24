# Apple app workflows for Tezbar beta.24

This lane ports Dash (queue 159), Xcode (191), and FaceTime (199) to Rust process extensions for Apple Silicon. The pinned upstream snapshots and manifests are under [upstream](upstream), and [source-pins.json](source-pins.json) records the source commits, manifest and icon hashes, store IDs, and exact command modes. Each package carries the original artwork and attribution.

| Port | Native workflows | Known gaps for independent review |
| --- | --- | --- |
| Dash | Discover installed docsets, search all docsets or a named docset, open a matched result in Dash, and create a Tezbar Quicklink. The result action re-runs its original search and checks the callback slot against the selected result before opening it. | Tezbar stores a static Quicklink to the scoped Dash search. The result callback index belongs to Dash, so an external Dash client can still change it between verification and dispatch. Live Dash versions, docset icon rendering, and snippet insertion need desktop review. |
| Xcode | All 21 pinned IDs, including menu-bar projects and builds, favorites, dependency lists, simulator and runtime actions, public catalogs, Swift project and snippet creation, documentation, and confirmed cache cleanup. The package picker receives the project path and URL as AppleScript arguments and leaves the final dependency choice in Xcode. | Recent projects use Spotlight under the home directory and filesystem modification time. Git worktree discovery, original project-ranking rules, GitHub repository metadata previews, some snippet and playground options, and simulator app container management are outside this port. The package picker depends on Xcode's Accessibility search-field metadata. Desktop review needs a disposable Xcode workspace and simulator. |
| FaceTime | Read contact names, numbers, and email addresses through macOS Contacts automation. Search or enter an address, choose audio or video, and confirm before handing the encoded recipient to FaceTime. The worker records recent contact IDs and audio preference only after the host acknowledges the handoff. | The interactive Contacts permission flow and FaceTime's handling of the handoff need desktop review. The fixture exercises contact ordering and launch requests using synthetic records and host replies. The production smoke exercises the unavailable-app branch without reading live contacts. |

## Verification

The row 191 cache and simulator safety follow-up has its own [Xcode verification package and receipt](xcode/verification/README.md).

The [beta.24 import receipt](beta24-macos-import.json) records the ZIP and worker SHA-256 hashes, installed command identities, and JSONL paths. The [packages](packages) directory contains the same ZIP bytes that the published host imported into separate disposable profiles. The [verification](verification) directory contains request and response frames from the fixture and production workers, plus a compile check for the production AppleScripts. Fixture-only native effects are recorded as argument arrays. The suite uses synthetic shell, Quicklink, confirmation, clipboard, and app-inventory replies. No calls or live project or contact edits were made.

Repeat on Apple Silicon with the published beta.24 host and the pinned Rust toolchain.

```sh
python3 tests/verify_macos.py \
  /tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar \
  --cargo /Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin/cargo
```

For independent review, start with [Dash callback validation](src/dash.rs), [Xcode action dispatch](src/xcode.rs), and [FaceTime recipient handling](src/facetime.rs). Review the source gaps above and the [real-worker fixture assertions](tests/test_protocol.py) before accepting the port evidence.

The [current Xcode archive](xcode/parent-acceptance/xcode-aarch64-apple-darwin.zip) and [beta.24 import receipt](xcode/parent-acceptance/beta24-macos-import.json) cover the cache recovery change. The worker leaves a substituted staging entry in place when it cannot verify the originally approved item.
