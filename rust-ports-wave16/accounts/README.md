# Accounts

Rust ports of 13 extensions for lamps, mail addresses, notes, health data and web services.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `elgato-key-light` | `configure-target-lights`, `discoverLights`, `toggle`, `increaseBrightness`, `decreaseBrightness`, `increaseTemperature`, `decreaseTemperature`, `apply-preset` | None | Lamps are found with mDNS or added by address. Commands control all or selected lamps. A lamp that moved to another address is searched for again. |
| `fastmail-masked-email` | `create`, `list`, `create-quick` | Fastmail API token with the Masked Email scope | Create, search, filter, block, delete and restore addresses. |
| `firecrawl` | `open-firecrawl`, `generate-llms-txt` | Firecrawl API key | Follows the job and offers `llms.txt` and `llms-full.txt`. Uses the credits of the account. |
| `github-profile` | `show-github-profile` | Username, access token without scopes | Profile, contribution calendar, streaks, repositories and activity charts. |
| `guerrilla-mail` | `generate_random_email_address`, `create_email_address`, `email_accounts` | None | Inboxes are renewed every 20 seconds while open. Pictures and scripts in mails are removed. |
| `hubspot` | `contacts`, `companies`, `deals`, `calls`, `communications` | Token of a private HubSpot app | Read only. Own company properties and number formats are supported. |
| `lifx` | `index`, `viewScenes`, `viewEffects`, `turnOnAllLights`, `turnOffAllLights` | LIFX Cloud token | Power, brightness, color, temperature, scenes, Move effect, cleaning. |
| `oura` | `index`, `summary`, `workouts`, `readiness`, `sleep`, `activity`, `resilience`, `stress`, `menu-bar` | An own Oura application, then sign-in in the browser | `menu-bar` is a menu bar item. |
| `postman` | `sendRequest` | Postman API key | Lists collections, fills in variables and sends GET requests. |
| `tana` | `quickAddCommand`, `manageTargetNodesCommand`, `manageSupertagsCommand` | Tana API token | Target nodes and supertags are kept on this computer. |
| `upnote` | `create-note`, `view-tag`, `create-notebook` | UpNote must be installed | Works through `upnote://` links. |
| `webflow-sites` | `index` | One or more Webflow API tokens | Sites with their pictures, links and assets. |
| `whoop` | `overview`, `biometrics`, `workouts` | An own WHOOP application, then sign-in in the browser | Recovery, strain, sleep and workouts. |

## Changes

- Deleting a masked address, a lamp preset, a target node, a supertag, a saved mailbox or a sign-in
  asks first. "Cancel" is the default answer.
- A change is sent once and never repeated. Only reads are repeated, at most twice, after HTTP 429,
  502, 503 or 504.
- If one of several lamps does not answer, the message names it.

## Secrets

- The sign-ins for Oura and WHOOP are encrypted for the current user on Windows (DPAPI) and kept in
  the login keychain on macOS. "Sign Out" deletes them. All other keys stay in the settings of
  Tezbar.
- Tests check that no token, key or code is in a view, a host call or a readable file.
- Keys go only to the service they belong to. Postman requests never carry the Postman API key, and
  a request with own headers does not follow redirects.

## Gaps

- Tested against the local fixture server only, never with a real account or lamp. The public
  services were asked a few times without credentials; all of them answered. The search for real lamps is
  tested with prepared mDNS packets only.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- `oura`, `whoop`: the originals sign in through applications that belong to Raycast. Here the user
  registers an own application and pastes the address of the last sign-in page.
- `whoop` `overview` and `oura` `summary` show their line as a message when they are run. They do not
  renew a subtitle in the launcher.
- `webflow-sites`: API tokens instead of the Raycast sign-in.
- `firecrawl`: the original can use a free Raycast proxy, which answered HTTP 500 when checked. Here
  an own API key is needed. The `maxCredits` setting belongs to the AI tool and has no effect.
- `postman`: only GET requests, as text of up to 1 MB. Authorization and environments of Postman are
  not applied; headers and variables can be entered in the form.
- `hubspot`: stages of own deal pipelines appear as their ids.
- `lifx`: a shorter list of named colors, any other color as hex. Move is the only effect.
- `elgato-key-light`: brightness and temperature only, no colors for light strips.
- `upnote`: a link on Windows holds about 2000 characters. A longer text goes to the clipboard, and a
  message asks the user to paste it.
- Changed settings reach the Oura menu bar item when its command is run again.
- AI tools are not included.
