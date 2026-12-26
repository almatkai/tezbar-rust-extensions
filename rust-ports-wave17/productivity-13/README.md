# productivity-13

Nine extensions for AI chats, sounds, addresses and projects, in native Rust. All run on Windows and macOS.
None was dropped, and none is for macOS only.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| kimi | `ask`, `saved`, `history`, `conversation`, `model` | Kimi API key for `ask` | Answers arrive piece by piece. Models can have a name, instructions and a token limit of their own. |
| ai-by-vercel | `refresh-models`, `ask-vercel-ai`, `ask-compare-models` | AI Gateway API key | One question can go to up to 20 models at once; each answer is billed on its own. |
| url-editor-pro | `url-editor-pro` | None | Works without a network. QR codes are made on this computer. |
| smallpdf | `smallpdf-tools` | None | Opens the 35 tools of Smallpdf in the browser. |
| moodist | `mix-sounds`, `toggle-playback`, `menu-bar`, `manage-presets`, `load-preset`, `set-timer`, `stop-all` | None | 89 sounds. Each is downloaded from moodist.mvze.net when it is first played, and kept. |
| monorepo-manager | `manageMonorepo` | The folder of your projects | Yarn and npm `workspaces`. |
| time-calculator | `calculate-time` | None | Adds up entries such as 8:30, 8.5 and 0830. |
| kinopio-inbox | `add-card`, `open-inbox` | Kinopio API key for `add-card` | A text that was not sent is there again next time. |
| azure-icons | `azure-icons` | One download of about 1 MB, after agreeing to Microsoft's terms | Copies an icon as an SVG file. |

Shared code: `src/kit.rs`, `src/task.rs` (background work) and `src/stream.rs` (answers piece by piece) come from
`productivity-05`. `src/chat.rs` is the chat format that Kimi and the AI Gateway share. `src/terminal.rs` follows
`project-openers` of wave 13.

## How Moodist plays

The app's audio feature plays a file for an open command, without a volume or repetition, so the extension mixes the sounds itself, in its own process. There is no
other program. While there is a mix, playing or paused, the Moodist menu is in the menu bar or system tray, and it keeps
the process alive when the window is closed. If the menu cannot be shown, nothing plays. "Stop All" removes the mix, the
menu and the process's reason to stay. After the command `menu-bar` the menu stays without sounds and comes back with
Tezbar, until its last entry removes it. When Tezbar quits, the sounds end, and the mix is there again, paused.

The sounds are not part of the package. The site's own notice puts them under the Pixabay Content License and CC0;
its code is MIT.

## Azure icons

The icons belong to Microsoft and are not part of the package. The first screen gives the terms in short, with a link to
the full ones: architecture diagrams, training material and documentation only, no cropping, turning or reshaping, and
not for one's own product. They are loaded from Microsoft's archive (V25) only after "Agree and Load Icons".

## Different from the originals

- kimi: Moonshot AI retired the K2 and `moonshot-v1` models. The list comes from the service, and retired models are left
  out. A model that was saved with one of them goes on with `kimi-k3`. The current models accept no temperature, so that field is gone. The token limit starts at the service's own 131,072,
  because it also covers the model's thinking. Every conversation is saved, and thoughts go back to the model as it wants them.
- ai-by-vercel: `refresh-models` registers models with Raycast AI in the original. Here it loads the list that the forms
  offer under "Choose Another Gateway Model". Deleting one conversation asks first, too. As in the original, comparisons
  are not saved.
- url-editor-pro: the original rebuilds the whole address and so loses repeated and empty parameters, user names and
  escapes. Here only the edited part is written anew, by the same rules. `?` and `#` typed into a path are escaped.
- smallpdf: the marks for the website's statistics are left out of the addresses.
- monorepo-manager: links to folders are not followed, a name or password in a Git address is not shown, and "Open With…" has the shortcut Cmd Shift O.
- moodist: the menu shows up to 12 sounds and 10 presets, because the app accepts 128 entries.

## What was checked

- Unit tests on both systems, and protocol tests with a local server for every command. kimi, ai-by-vercel, moodist,
  kinopio-inbox and azure-icons each have failures and the recovery from them.
- Two windows that go on with the same conversation at once, a stopped answer, a closed window and a damaged file.
- url-editor-pro and time-calculator against results of the original's code.
- The real archive of Azure icons, the public model list of the AI Gateway, five files and the notice of moodist.mvze.net, all 35 Smallpdf
  addresses, and the documentation of Kimi, Vercel and Kinopio.

## Gaps

- **Moodist was never heard.** The tests use a stand-in for the sound output; only decoding and looping ran for real.
  Try it once on each system. After a change of the default output, pause and resume the mix.
- **kimi, ai-by-vercel and kinopio-inbox were never used with a real key.** No view of this lane was looked at in the app.
- moodist: a preset cannot get a quicklink, because the app has no links to commands. The number of sounds next to the
  icon exists only on macOS. Downloaded sounds stay in the extension's folder.
- time-calculator: as in the original, `8,5` counts as 8 hours. The cursor does not jump to the next line after four digits.
- monorepo-manager: packages that only pnpm, Lerna or Nx list are not found, as in the original.
