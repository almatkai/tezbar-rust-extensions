# security-02

Ten Raycast extensions as native Rust executables. `src/kit.rs` holds the screens, forms, confirmations and
rows, `src/share.rs` what Cryptgeon and Yopass have in common. Nine work on Windows and macOS; `yasb` is for
Windows only, because the program it controls exists only there.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| aegis | `search-aegis-otp` | an export from Aegis and its password | TOTP, HOTP and Steam codes. The export is opened in memory, and nothing decrypted is written. The cost of the key derivation that the file asks for is limited. |
| braid | `search-docs`, `search-iconography` | none | The pages come from the list in the original's repository, the icons from Braid's repository on GitHub, kept for a day. |
| cache-control-builder | `index` | none | Explanations are written for this port. |
| cryptgeon | `create-note`, `send-encrypted-text` | none, or your own server | Texts and files are encrypted here. The key is only in the part of the link behind `#`. |
| fathom | `search-meetings`, `search-team-members` | Fathom API key | Summaries, transcripts, action items, exports and recordings. The meetings fetched so far are searched on this computer. |
| glossary | `search-in-the-glossary`, `insert-term`, `import-terms`, `export-terms` | none | An import shows what it adds, changes and skips before anything is saved. |
| lichess-org | `index` | none | |
| musicbrainz | `search` | none | At most one request a second. The program name sent along names no person. |
| yasb | `start`, `stop`, `reload`, `update`, `version`, `enable-autostart`, `disable-autostart`, `show-bar`, `hide-bar`, `toggle-bar`, `toggle-widget`, `monitor-information` | YASB | Windows only. Uses `yasbc` with a list of arguments. |
| yopass | `encryptmessage` | none, or your own server | The former addresses `yopass.se` and `api.yopass.se` are replaced by `share.yopass.se` and `api2.yopass.se`, where the project runs its public service now. |

Cryptgeon and Yopass ask once before anything is sent, and a failed attempt is never repeated by itself.
Links appear on no page and in no file: they go to the clipboard, and stay in memory for "Copy Link Again".

`tests/aegis_encrypted.json` is the encrypted vault that the Aegis project publishes with its own tests
(password "test").

## Dropped

**openfortivpn** needs administrator rights and has to keep running after its command, because the program is
the VPN connection itself. Tezbar ends the processes of an extension with the extension, on purpose, and
offers no way to start a program with administrator rights. The original starts `sudo openfortivpn` through a
shell, leaves it running, and relies on a `sudoers` rule that needs no password. It runs on macOS only.

## Gaps

- **Copied codes and links are ordinary clipboard text.** `host.clipboard.write` cannot mark a copy as private,
  so they can stay in the clipboard history. Aegis codes can be typed into the other app instead.
- **aegis**: MD5 codes, mOTP and Yandex codes are counted but not shown. A counter-based code does not raise
  the counter, because the export is never changed.
- **braid**: the choice of a browser ("Open With") is missing; the app has no such list for web addresses.
- **cryptgeon**: only servers with version 2. Others are refused before anything is encrypted.
- **fathom**: a download runs only while the command is open; the original starts a second program for it. The
  settings for logging and for Raycast's own notifications are gone, because they would do nothing. The AI
  tools are not ported. Meetings and transcripts are kept unencrypted in the data folder of the extension; they
  are thrown away when another key is used or after 30 days without an update. Beyond 24 MB of text, older
  meetings are kept without their transcripts, so a search does not look into those.
- **yasb**: `update` only says whether there is a new version and opens its page, because `yasbc update` asks in
  a terminal. `toggle-widget` exists only in some versions of YASB; others answer with a message that says so.
- **Not tried with real services or programs**: a Fathom account, an installed YASB, the Fathom desktop app, and
  sending to the public Cryptgeon and Yopass servers. The tests use local answers in the shapes of the real
  ones. The encryption is checked with published values and by opening the results again.

## Checks

`python rust-ports-wave17/tools/remote.py security-02` printed `security-02 PASSED` on 2026-12-25: 61 unit tests
on Windows and 57 on macOS, and 18 protocol tests on Windows and 17 on macOS (those of `yasb` run only on
Windows). The packages were not imported into the app.
