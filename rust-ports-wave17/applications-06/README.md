# applications-06

Twelve Raycast extensions as native Rust executables for Windows and macOS. `src/kit.rs` holds the screens,
forms, confirmations and rows, `src/job.rs` the work that goes on while a page is open, `src/ai.rs` the four AI
services, `src/groq.rs` the GROQ formatter and `src/secrets.rs` the encrypted store.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| bark | `send-message-to-bark`, `quick-send-message-to-bark` | device key, or the address the app shows; own server possible | The key goes in the body of a POST. The quick command asks first when the text comes from the selection or the clipboard. |
| uptime-robot | `account-details`, `monitors` | main API key | Kept for a day, as in the original; "Refresh" asks again. Deleting asks first. Passwords and address parameters of monitors are not shown. |
| synology-download-station | `list-tasks`, `add-task` | NAS address, user, password | Name, password and session go in the body only. Signs out when the command closes. A refused password is not tried again by itself. |
| gradle-plugins | `index` | none | Reads the pages of the Gradle Plugin Portal, which has no interface for searching. |
| update-clash-subscription | `index` | `name \| https://…`, own rules if wanted | Downloads, checks, adds the rules, checks again and only then replaces the file, in one step. Any failure leaves the old file. |
| twingate | `search-resources`, `recent-resources` | network address, API key | Read access is enough for the key. The programs on the computer are not controlled: the original only opens addresses, too. |
| text-enhance | `index`, `history` | a key for OpenRouter, OpenAI, Anthropic or Google, or Tezbar AI | The history is encrypted. |
| groq-tools | `format-groq`, `format-groq-from-clipboard`, `format-groq-in-place` | none | Works without a network. |
| safe-secret | `share-a-secret` | none, or your own server | Asks before the text is sent. Link and PIN go to the clipboard. |
| shakespearify | `index`, `history` | Gemini API key | |
| universities | `index` | none; Geoapify key for maps | |
| commit-message-formatter | `search-commit-type`, `generate-commit-message` | OpenAI API key, or another server with the same interface | |

Default models, checked against the lists of the providers on 2026-12-25: `gpt-6-luna` (commit-message-formatter;
the original's `gpt-4o-mini` ends on 2027-01-14), `gemini-3.8-flash` (shakespearify), and in text-enhance
`openai/gpt-6.1-terra`, `gpt-6.1-terra`, `claude-sonnet-5-6` and `gemini-3.8-flash`. All of them can be changed in
the settings.

## Dropped

- **searchcaster**: the service is gone. `searchcaster.xyz/api/search` answers HTTP 410 and says that it is
  deprecated. There is no other address in the original.
- **go-to-rewind-timestamp**: it only opens a moment in the Mac app Rewind. The app is discontinued, and an update
  switched off all recording on 2025-12-19
  ([9to5Mac](https://9to5mac.com/2025/12/05/rewind-limitless-meta-acquisition/)). `rewind.ai` belongs to something
  else now. Someone who still has the app may be able to open old recordings; that was not tried.

## Different from the originals

- **bark**: the original sends through Apple with a key that is built in. The port uses the public Bark server or
  your own, so it needs the device key, not the long device token.
- **synology-download-station**: a new setting accepts a certificate the NAS made itself. It is off, and counts
  only for the address in the settings. Plain http is possible only inside your own network.
- **update-clash-subscription**: the subscription is a password setting, because its address holds a token. No other
  server is told that address after a redirect.
- **twingate**: the mode with made-up sample data is gone.
- **text-enhance**: a form cannot react while it is filled in, so presets, the list of models and the clipboard are
  actions. "Raycast AI" is Tezbar AI, whose model is chosen in the app.
- **shakespearify**: the model is a setting. The original always asks `gemini-1.5-flash`, which is
  no longer offered.
- **universities**: `geocode.maps.co` needs a key of its own now, so Geoapify, which draws the map, also finds the
  place. The map is loaded when it is asked for.
- **commit-message-formatter**: at most five suggestions. Nothing is copied before it is chosen.
- **groq-tools**: written anew instead of using the original's WebAssembly file, whose mistakes (parentheses that
  were needed, large numbers, `a["c-d"]`) are not repeated. Comments are dropped, as in the original.

## Gaps

- **Copied secrets are ordinary clipboard text**, so the link and PIN of safe-secret can stay in the clipboard
  history. `host.clipboard.write` cannot mark a copy as private.
- **gradle-plugins** depends on the layout of the portal. When that changes, the extension says so.
- **twingate** loads at most 2,000 resources and shows 200 rows at a time; typing narrows them down.
- **universities** shows the first 300 results. The university list itself is a volunteer project without a
  promise of service.
- **uptime-robot** uses version 2 of the interface, like the original.
- **Not tried with real accounts or devices**: Bark, UptimeRobot, a Synology NAS, Twingate, Clash, Geoapify, a sent
  secret, and the four AI services. The tests use local answers in the shapes of the real ones.

## Checks

`python rust-ports-wave17/tools/remote.py applications-06` printed `applications-06 PASSED` on 2026-12-25: 40 unit
tests and 21 protocol tests on both Windows and macOS. The one `UNEXPECTED NOTICE` of text-enhance is the intended
warning about a text the service did not finish. The packages were not imported into the app.
