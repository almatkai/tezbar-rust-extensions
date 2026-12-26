# security-01

Eleven Raycast extensions as native Rust executables. `src/shared.rs` holds the screens, rows, forms and
the order by use, `tools.rs` finds and runs command line programs, `secrets.rs` encrypts for the current
user, `otp.rs` makes one-time codes, `vault.rs` reads password stores for `pass` and `password-store`,
`groq.rs` records and transcribes for `speech-to-text`. All eleven work on Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| baidu-ocr | `clipboard-ocr` | Baidu API key and secret key | Reads the picture on the clipboard and copies its text. |
| dot-new | `index` | none | The directory comes from whats.new and is kept for a day. A typed address can be opened too. |
| ente-auth | `index`, `sign-in`, `export`, `import`, `delete` | an Ente account, or Ente's command line program | The password never leaves the computer. Keys are encrypted for the current user, and the cache holds only what the server encrypted. |
| kubens | `kubens` | `kubens` or `kubectl` | |
| mullvad | `mullvad`, `selectLocation`, `connect`, `disconnect`, `reconnect` | the Mullvad app | The check of the connection works without the app. |
| nanoid | `nanoid` | none | |
| pass | `index` | GnuPG and a store in `~/.password-store` | Asks GnuPG directly, so `pass` itself is not needed. |
| password-store | `pass` | GnuPG; `pass` for changes | The passphrase from the settings goes to GnuPG through its input, never as an argument. |
| sourcetree | `index` | Sourcetree | Reads the bookmarks of the macOS and of the Windows version. |
| speech-to-text | `record-transcription`, `transcription-history` | Groq API key; [SoX](https://sourceforge.net/projects/sox/) for recording | Sound files work without SoX. Recordings stay on the computer until they are deleted in the history. |
| substack | `search-substack-posts`, `search-substack-profiles`, `create-substack-draft`, `manage-accounts`, `list-my-drafts` | session cookie, only for drafts | Cookies are encrypted for the current user. Nothing is published. A draft that Substack did not keep whole is shown for review and not made again. |

Decrypted values stay in the memory of the extension. Lists show dots until a value is asked for.

## Dropped

**dribbble** has nothing left to port: its source is one page that says it is deprecated. The service it
used is gone too. `api.dribbble.com/v1/shots` and `/v2/shots` answered 404 on 2026-12-25, and Dribbble's
[list of changes](https://developer.dribbble.com/changes/) says that version 1 ended in 2018 and version 2 has
no lists of shots.

## Gaps

- **Copied secrets are ordinary clipboard text.** `host.clipboard.write` has no option for concealed text,
  so passwords and codes can appear in the clipboard history. Pasting avoids that.
- **ente-auth**: only time-based codes (no HOTP or Steam). An account whose only second step is a passkey
  cannot sign in here; `import` works for it. Pictures of services are off at first, because loading them tells
  GitHub which services somebody uses, and only Ente's own collection is used.
- **password-store**: generate, insert, rename and delete need the `pass` program, which is usually missing
  on Windows. Reading works there with GnuPG alone.
- **pass** and **password-store** read one-time codes from `otpauth://totp/` links only.
- **speech-to-text**: Groq has retired the Distil model, so it is no longer offered. For a saved choice the
  turbo model is used, which Groq names as its successor. One recording ends after 13 minutes, the size that Groq accepts.
- **substack**: Substack has no public interface for drafts. The port does what Substack's editor does, and that
  can change. Text of drafts with parts that Markdown does not have can only be edited in Substack.
- AI tools of the original extensions are not ported.
- **Not tried with real services or programs**: Ente, Groq, Baidu and Substack accounts, GnuPG, `pass`, Mullvad,
  a cluster, Sourcetree, SoX and a microphone. The tests use local answers and stand-ins in the shapes of
  the real ones. The cryptography of Ente was checked against data from libsodium and a published SRP library. The
  macOS keychain was replaced by a file in the tests. The usual places of Sourcetree, Mullvad, GnuPG and SoX
  on Windows were not checked on a computer that has them.

## Checks

`python rust-ports-wave17/tools/remote.py security-01` printed `security-01 PASSED` on 2026-12-25: 72 unit tests
on Windows and 69 on macOS (some are for one system only), and 20 protocol tests on each. The packages were
not imported into the app.
