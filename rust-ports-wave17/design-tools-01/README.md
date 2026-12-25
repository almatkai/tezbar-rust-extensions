# Design Tools 01

Rust ports of seven extensions for colors, icons, avatars, notes, tunnels and films. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `palette-colors` | `save-color-palette`, `manage-color-palettes`, `import-color-palette`, `create-colors-with-ai` | An AI provider in Tezbar for `create-colors-with-ai` | Palettes of up to 15 HEX colors with keywords. Copies them as JSON, CSS classes, CSS variables, text or a Coolors.co link. |
| `iconpark` | `search-icons` | None | The icons of `@icon-park/svg` 1.4.2 with size, stroke, theme and colors. Copies or saves SVG. |
| `avatar` | `generate-avatar` | None | 17 DiceBear styles and Multiavatar for any text. Copies addresses, code or the picture; saves SVG and PNG. |
| `trakt-manager` | `search-media`, `movies`, `shows`, `episodes`, `watchlist`, `up-next`, `lists`, `dropped-shows`, `calendar`, `history`, `discover`, `search-people`, `recommendations` | Client ID of an own app on Trakt, entered in the command, then a sign-in with a code on Trakt's website | Search, watchlist, ratings, history, check-ins, personal lists, calendar and recommendations. |
| `paper` | `index`, `create-paper` | None | Markdown notes in colored categories. Deleted notes stay under "Deleted". |
| `ssh-tunnel-manager` | `index` | An `ssh` program; hosts that `ssh` knows already and keys that need no password prompt | Local and remote port forwardings, opened and closed with one key. |
| `vueuse-functions` | `index` | None | Searches the function list of VueUse and opens the documentation. |

## Behaviour worth knowing

- Everything that deletes, drops, disconnects or signs out asks first. Saved files never replace others.
- `iconpark`, `vueuse-functions` and Multiavatar read files of public packages from jsDelivr. They are kept
  (90, 3 and 90 days), read as data and never run. An older copy is used when the network fails.
- `avatar`: the typed text is sent to DiceBear, which draws the pictures. The Multiavatar designs may not be passed
  on, so the generator is downloaded when it is needed and not part of Tezbar.
- `trakt-manager`: a change is never sent twice, and an answer that changed nothing is shown as "Nothing Changed".
- `trakt-manager`: client ID and tokens are encrypted for the current user on Windows (DPAPI) and kept in the login
  keychain on macOS. Tests check that none of them is in a view, a host call or a readable file.
- `ssh-tunnel-manager`: a tunnel stays open after the command and Tezbar close. It is found again by its process
  number and start time, so another program is never stopped by mistake. `ssh` runs with `BatchMode=yes`: it cannot
  ask for a password or a new host key, and its last message is shown instead.
- `ssh-tunnel-manager` on Windows: Tezbar ends all processes of an extension soon after its command closes. For a
  tunnel to outlive that, `ssh` is started as a child of Windows Explorer, outside this cleanup. Whoever reviews
  this lane should agree to that; the code is `under_explorer` in `src/ssh_tunnel_manager/process.rs`.

## App registration for Trakt

Without a client ID every Trakt command shows what to do: create an app at `https://app.trakt.tv/settings/apps` with
the redirect URI `urn:ietf:wg:oauth:2.0:oob` and copy its client ID. The client secret is not needed.

## Gaps

- `trakt-manager`: never tried with a real account or a real app registration. Try both before release.
- `trakt-manager`: there is no default app, so every user has to register one.
- `trakt-manager`: a grid or list shows at most 400 titles. Ratings and lists are chosen on screens of their own,
  because Tezbar has no submenus.
- `ssh-tunnel-manager`: no real SSH connection was ever opened. The tests use a stand-in for `ssh`, and test builds
  on Windows start it the usual way, so starting it under Explorer is untested. Try one tunnel on each system.
- `avatar`: Multiavatar has no address that other programs may load, so its row offers no address and no browser
  page. Tezbar shows at least two columns, also when "1" is chosen.
- `iconpark`, `vueuse-functions` and Multiavatar need the network the first time.
- `palette-colors`: `create-colors-with-ai` was tested with canned answers only.
- AI tools are not included.
