# applications-07

Ten Raycast extensions as native Rust executables. Nine run on Windows and macOS, windows-screenshot on Windows
only. `src/kit.rs` holds the screens, forms, confirmations and rows, `src/job.rs` the work that goes on while a page
is open, `src/mdns.rs` the search for devices in the network, `src/hue_bridge.rs` the pinned connection to a Hue
Bridge, `src/program.rs` the search for installed programs, `src/tab.rs` the browser tab (from data-02) and
`src/secrets.rs` the encrypted store.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| leafcast | `pair-device`, `control-lights`, `identify`, `toggle-power`, `next-effect`, `previous-effect`, `brightness-up`, `brightness-down` | pair once with a Nanoleaf device | Searches the network only on "Attempt Auto-Scan". The token is encrypted. Plain http, to private addresses only: the device offers nothing else. |
| openhue | `lights`, `rooms`, `scenes`, `setup` | press the button on the Hue Bridge, or address and key in the settings | Setup asks `discovery.meethue.com`, as the original does. The certificate shown at pairing is pinned. |
| multiviewer | `start-stop`, `manage-players` | MultiViewer has to run; its address is a setting | Every change is sent once. |
| v2raya-control | `toggle`, `status` | address, user and password of your v2rayA | The password goes only into the login request to that address. |
| contentful | `search`, `search-assets`, `search-users` | space id, personal access token | Reads only. The token goes in a header. |
| windows-screenshot | `capture-screen`, `capture-window`, `capture-region`, `extract-text` | none | Windows only. |
| bird | `bookmarks`, `likes`, `whoami`, `check` | the `bird` program | Removing a bookmark asks first. Tokens in what the program prints are hidden. |
| purpleair | `index` | sensor indices, API key; read keys for private sensors | Each request costs points of the key. The nearest sensor is kept for an hour. |
| ugly-face | `index` | none | Works without a network. See the licence below. |
| pretty-pr-link | `copy-formatted-link`, `copy-formatted-urgent-link` | none; macOS asks to allow control of the browser | Reads the address and title of the current tab. |

## Licence of the ugly-face drawing

The drawing is a port of [ugly-avatar](https://github.com/txstc55/ugly-avatar) by Xuan Tang (commit
`220838e89c6e537c1b49337149ea273483f1f313`), which the original extension copied. Its licence is **CC BY-NC 4.0**: the
author has to be named, and it is **not for commercial use**. The notice is in the header of `src/ugly_face.rs` and in
every SVG the extension makes. Decide before publishing whether that fits Tezbar; if not, leave this extension out.

## Dropped

- **bmw**: it works only with the access of the maker's own app. The library it uses, `bmw-connected-drive` 2.1.0, has
  the subscription keys of the MyBMW app built in and signs in with that app's own client id and secret, which it
  fetches from `/eadrax-ucs/v1/presentation/oauth/config`. The login also needs a captcha now, and BMW blocked such
  third-party programs on 2025-09-29, according to the README of
  [bimmer_connected](https://github.com/bimmerconnected/bimmer_connected).

## Different from the originals

- **leafcast**: a scan starts only when asked for. The tools for Raycast AI are not included.
- **openhue**: the key is encrypted instead of written to `~/.openhue/config.yaml`, and is not shown. An existing file
  of the OpenHue program is read. When the bridge shows another certificate, nothing is sent until it is paired again.
- **contentful**: an archived entry is called archived, also when it was never published.
- **windows-screenshot**: the original starts a helper program with a keyboard hook. The port draws its own window for
  the choice, which is closed afterwards; Esc and Space are taken only while it is open. A picture of a
  window has no invisible borders. The Pictures folder is the one Windows uses, also when OneDrive moved it.
  "Open Screenshot" on the final message is missing, because such a message has no buttons.
- **bird**: the setting `defaultCount` had no effect in the original and is left out.
- **purpleair**: the place for "nearest sensor" comes from `ipwho.is`, which sees only the internet address. The nearest
  sensor can fail without hiding your own ones.
- **ugly-face**: the shapes are the same as the original's for the same random numbers. Colors are chosen on pages of
  their own, and without transparency. A side can have at most 2,048 points.
- **pretty-pr-link**: the title of the pull request comes from the title of the tab, not from inside the page.

## Gaps

- **bird**: its maker gave the program up. The npm package `@steipete/bird` 0.8.0 is marked as no longer supported and
  its GitHub page is gone. Installed copies may stop working whenever X changes something.
- **Not tried with real devices or accounts**: a Nanoleaf device, a Hue Bridge, MultiViewer, v2rayA, Contentful, an X
  account, PurpleAir with a key, and a browser tab. The tests use local answers in the shapes of the real ones. The
  pinned connection was tested against a real TLS server on the test computer.
- **windows-screenshot**: the window for choosing was never opened on a real screen, because the tests must not look at
  one. Its drawing and its reactions to mouse and keys are tested on a made-up picture, and the text recognition of
  Windows on a drawn one. Try region, window and several screens with different scaling by hand before publishing.
- **windows-screenshot**: when another program has already reserved Esc or Space for itself, the window reacts to that
  key only while it is in front.

## Checks

`python rust-ports-wave17/tools/remote.py applications-07` printed `applications-07 PASSED` on 2026-12-25: 42 unit
tests and 20 protocol tests on Windows, 36 and 18 on macOS (windows-screenshot is not part of the macOS build). There
was no `UNEXPECTED NOTICE`. The packages were not imported into the app.
