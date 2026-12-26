# Media 05

Rust ports of six extensions for an Apple TV, Dokploy servers, new projects, customer feedback, Plex streams and bookmarks. All run on macOS and Windows.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `apple-tv-remote` | `remote`, `ask`, `setup`, `launch-app`, `type-text`, `menubar`, and 18 commands for one button each: `play-pause`, `home`, `up`, `down`, `left`, `right`, `select`, `back`, `volume-up`, `volume-down`, `skip-forward`, `skip-back`, `context-menu`, `app-switcher`, `control-center`, `sleep`, `wake`, `screensaver` | An Apple TV in the same network, paired once with the PIN on its screen | Buttons, apps, text, and "play a show on an app". |
| `dokploy` | `instances`, `deploy-service`, `deployments`, `menu-bar` | Address and API key of one or more Dokploy servers, entered in `instances` | Projects, services, logs, deployments, domains, backups, Docker, storages, users and server health. |
| `ideate` | `create-project`, `add-init-preset`, `manage-presets` | None | Makes a folder, runs the command of the preset in it and opens it in an application. |
| `productlane` | `index` | Productlane API key that may write threads, and an e-mail address | Sends an insight and gives its address. |
| `tautulli` | `view-tautulli-streams` | Address and API key of a Tautulli server | Who is watching what, and how it is streamed. |
| `webbites` | `webbites`, `save-to-webbites` | E-mail address and password of a WebBites account | Bookmarks and notes as pictures or as a list. |

## Behaviour worth knowing

- `apple-tv-remote` speaks Apple's Companion protocol itself; no other program is needed. The pairing is kept in the
  keychain on macOS and in an encrypted file on Windows, and never appears in arguments or views. A PIN is good for one
  attempt. When the Apple TV has moved to another port, it is found again and the new port is saved.
- `apple-tv-remote`: typed characters in `remote` are buttons (W, A, S, D, space and so on), and T opens a field for text.
- `apple-tv-remote`: `ask` looks up where a title can be watched at JustWatch and YouTube videos at YouTube. Both learn
  the title, and neither needs a key. Answers of JustWatch are kept for a day. Netflix and Spotify ignore links on an
  Apple TV, so their own search is used; everything else falls back to the search of the Apple TV. The command says
  whether playing really started.
- `dokploy` keeps the instances with their API keys encrypted and sends a key only to its own server, in a header. Plain
  http is allowed for a home server. Whatever stops, restarts, deploys, cleans or deletes asks first and is sent once;
  starting a service needs no question. Values of environment files are hidden until "Reveal Values".
- `ideate` runs the command of the preset as it was typed, in the new folder. When a folder of that name exists, it is
  used as it is, like in the original. A command has four minutes; when it fails, the folder stays and a message says so.
- `productlane`: the first API of Productlane, which the original uses, answers 410 `api_v1_removed`. The port uses the
  second one, where an insight is a thread. Keys of the first API have to be replaced.
- `tautulli` sends its key in the body of a POST request, so it is not in an address.
- `webbites` sends the password to the sign-in address only and keeps the session encrypted. A session that ran out is
  renewed once.

## Gaps

- `apple-tv-remote` was tested only against an Apple TV made for these tests, and the search in the network was not
  tried at all. Pairing, buttons, text and playing have to be tried with a real Apple TV before release.
- The other ports were tested with a fixture server only. Never tried: a real Dokploy or Tautulli server, and a
  Productlane or WebBites account. The addresses of JustWatch, YouTube, WebBites, Productlane and the Dokploy templates
  were checked by hand and answer.
- `psn` was dropped. Sony has no public API. The original signs in with a session token copied from the browser and the
  client id, secret and return address of Sony's own Android app, and the trophy service answers 401 without that.
- `apple-tv-remote`: "Create Quicklink" is left out. Alt+Enter and held keys do not work as in the original; the action
  "Hold" and `context-menu` hold Select.
- `dokploy`: submenus became lists of their own. The AI tools are left out. The app does not run commands by itself, so
  the 15 minutes in the manifest have no effect; the menu bar item refreshes itself while Tezbar runs.
- `tautulli`: the widget is left out.
- `productlane`: the address of a new insight (`productlane.com/feedback/<id>`) could not be checked without an account.
- `webbites`: rows without a picture of their own get no icon from a favicon service, and the list is loaded anew each
  time instead of being shown from a cache first.
- Copied keys and passwords (`dokploy`) can end up in the clipboard history; an extension cannot prevent that.
