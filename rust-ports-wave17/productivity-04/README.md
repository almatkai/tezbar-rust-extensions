# productivity-04

Ten note, task, AI and music extensions, in native Rust. All run on Windows and macOS, except `raycast-ia-writer`.

| Extension | Commands | Setup | Notes |
|---|---|---|---|
| advanced-speech-to-text | `dictate`, `recording-history` | SoX and an OpenAI API key | Recording starts when the command opens. The text is copied and pasted by itself, as in the original. Recordings stay on the computer for 24 hours. |
| dash-off | `email-selected-text`, `email-form` | A Google client ID of your own ("Desktop app", with the Gmail API on), then the sign-in in `email-form` | Asks before each email. The first address is "To", all others are "Bcc". |
| getsound | `play`, `stop`, `skip` | None | Plays music of getsound without a window, one track after another, until it is stopped or Tezbar quits. |
| lastpass | `index` | LastPass CLI (`lpass`), email and master password | Passwords are never written to a file. |
| mistral | `ask`, `conversations`, `system-prompt` | Mistral API key | Pictures come from a file or the clipboard. |
| morning-coffee | `setup`, `index` | None | |
| multilinks | `multi-links`, `create-link`, `open-multilink` | None | Each group can have its own browser. |
| raycast-ia-writer | `daily-note`, `quick-note`, `quick-search` | iA Writer for Mac, and its token for `quick-note` | **macOS only**: the Windows version of iA Writer has no URL commands. |
| raytaskwarrior | `list-active-tasks`, `addTaskSimple`, `addTaskAdvanced` | Taskwarrior (`task`) | |
| rsync-commands | `rsync-commands` | rsync, and SSH without a password for other computers | A new or changed command is shown before its first run, unless the setting turns this off. |

Shared code: `src/task.rs` runs something in the background and shows its result, `src/lease.rs` keeps an extension alive
without a window, `src/stream.rs` reads answers piece by piece, `src/programs.rs` finds and runs programs,
`src/google.rs` with `src/vault.rs` signs in to Google, `src/browsers.rs` finds browsers, `src/kit.rs` has small helpers.

## Dropped

- **scheduler** runs Raycast commands at set times through `raycast://` deep links. Tezbar registers no link scheme,
  `host.window.launchCommand` opens only views of the same package, and the `interval` of a manifest is stored but never
  run. Nothing would be left that it could start.

## Different from the originals

- mistral: Pixtral 12B ended on 31 December 2025, Pixtral Large on 31 May 2026, and Codestral ends on 31 December 2026.
  They are no longer offered. A saved choice now uses Ministral 14B, Mistral Medium and Mistral Small. Mistral names
  no successor for Codestral, but describes Mistral Small as a coding model, too.
- advanced-speech-to-text: speech always goes to `gpt-transcribe`, because OpenAI switches `whisper-1` and
  `gpt-4o-transcribe` off on 26 February 2027. The settings for the model and the temperature, which only those took,
  are gone. Texts are formatted by `gpt-6-luna` in place of `gpt-4o-mini`.
- dash-off: the original uses the Google client of Raycast. Here the user needs one, and `email-selected-text` says so when it is
  missing. It does not open the form by itself.
- getsound uses the system's own player, so nothing has to be installed.

## What was checked

- Unit tests on both systems, and protocol tests with a local server for every command, with a failure and the recovery
  from it for every service. LastPass, Taskwarrior, rsync, SoX, the music player, the browsers and iA Writer were stand-ins.
- Four addresses of getsound's music, without playing it. Three exist and one is missing; missing tracks are skipped.

## Gaps

- **No real program, account, microphone or speaker was used.** Try lastpass, raytaskwarrior, rsync-commands,
  getsound and advanced-speech-to-text once on each system before publishing. No view was looked at in the app.
- lastpass, raytaskwarrior and rsync-commands on Windows need builds from Cygwin or MSYS2. None of them was tried.
- lastpass: a copied password can stay in the clipboard history, because the app has no hidden way to copy.
- rsync-commands: variables that the command before sets are not visible to rsync, SSH cannot ask for a password, and
  wildcards are filled in only on macOS.
- mistral: takes only what is in the clipboard now, not the clipboard history, and no HEIC pictures.
- advanced-speech-to-text: a recording is at most 13 minutes long, because OpenAI takes files up to 25 MB.
- dash-off sends plain text only.
- getsound: when the next track cannot be loaded for some minutes, the music ends without a message.
- raycast-ia-writer: iA Writer comes to the front with every command, and takes at most 4,000 characters for a note.
- morning-coffee and multilinks show no website icons, so that no other service learns the addresses.
