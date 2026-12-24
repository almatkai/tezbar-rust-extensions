# Google Meet and Google Drive for Tezbar beta.24

The Windows x64 executables are [google-meet.exe](target/debug/google-meet.exe) and [google-drive.exe](target/debug/google-drive.exe). Each package has its own schema-v3 manifest and process identity. The manifests and [source-pins.json](source-pins.json) target Tezbar host commit `03cc540`.

| Queue row | Native ID | Store identity | Upstream revision | Commands |
| --- | --- | --- | --- | --- |
| 140 | `com.tezbar.native.google-meet` | `3a865776-1f58-487b-8dcb-b9ac43d35c41` | `774b77bd7549b6a130cfbc7648ccb09a3c2b17b5` | `default-profile`, `default-profile-and-refocus`, `manual-profile`, `manual-profile-and-refocus` |
| 144 | `com.tezbar.native.google-drive` | `c0adce9e-aca2-47b9-8cdc-140003e8b276` | `dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8` | `index` |

[Google Meet pinned manifest](https://github.com/raycast/extensions/blob/774b77bd7549b6a130cfbc7648ccb09a3c2b17b5/extensions/google-meet/package.json) and [Google Drive pinned manifest](https://github.com/raycast/extensions/blob/dccfc8877dd0e658295cb4b6d29b4a0a1b79baf8/extensions/google-drive/package.json)

## Google Meet

1. In a Google Cloud project you own, enable the Google Meet API and configure the OAuth consent screen. For an External app in Testing, add the Google accounts you plan to use as test users.
2. Create a **Desktop app** OAuth client. Start Create Meet in Tezbar and choose **Configure Cloud Client**. Paste the client ID and the matching Desktop client secret if Google issued one. Use the locally saved credential for subsequent launches.
3. Choose **Sign In to Google** and complete consent in your browser. Return to Tezbar and choose **Finish Sign-In**. For additional accounts use **Create Meet with Specified Profile** and choose **Add Google Account**. Each named profile is linked to the verified email returned by Google.
4. Choose **Create Meet**. Use the Accounts view in the manual-profile command to sign out of individual profiles, the default account, or all Meet accounts. Signing out removes Tezbar's local grants. To revoke Google-side access as well, remove the connection from your Google Account.

The port uses Google Desktop OAuth with an ephemeral IPv4 loopback callback, PKCE S256, state, and offline access. It calls Meet `spaces.create` with the `meetings.space.created` scope. Named profiles also request OpenID and the email scope to identify the selected account. Credentials and tokens are protected by current-user DPAPI on Windows. The macOS code uses Keychain and was outside this validation run. Cloud configuration, consent policy, user eligibility, and live creation remain to be verified with a real user-owned client. [Google Desktop OAuth](https://developers.google.com/identity/protocols/oauth2/native-app) · [Meet spaces.create](https://developers.google.com/workspace/meet/api/reference/rest/v2/spaces/create) · [Google UserInfo](https://developers.google.com/identity/openid-connect/reference#userinfo)

The Store port's macOS implementation obtains a URL by automating the browser or Meet PWA. This port creates the room via the Meet API and opens the resulting URL in the browser for ordinary Create commands. Named profiles pass the email as a browser account hint. Joining still depends on the browser's own sessions. Refocus commands copy the URL and hide Tezbar, without foregrounding a meeting tab. PWA targeting, browser-tab polling, and explicit previous-application activation were outside the port.

## Google Drive

Mount or mirror Drive with Google Drive for desktop. Start **File Search** and set **Google Drive root path** in extension preferences if the mount is ambiguous or lives at a custom location. On Windows the default can use a single drive letter containing `My Drive`. On macOS the default checks for a single modern File Provider mount as well as the legacy home folder. Use an explicit root to include shared drives.

This Store identity searches the local mount. It has no Drive API or OAuth requirement. It includes fuzzy search, open, reveal, path copying, local favorites, details, filtering, and reindexing. The bounded index is held in memory and rebuilt on first use after a restart. Scheduled reindexing is checked when the view next loads or handles a search. The upstream persistent SQLite index, custom generated previews, Quick Look, and separate Open With picker were outside the port.

## Validation

Run in this directory on Windows with cached Cargo dependencies. The first build enables the loopback-only fixture endpoints, and the last build restores the production binaries.

```powershell
cargo build --offline --locked -j 1 --features fixture-network
python tests/protocol.py --bins target/debug
cargo build --offline --locked -j 1
python tests/protocol.py --bins target/debug --production-smoke
```

The harness exercises the Rust executables via the beta.24 JSONL process contract with isolated fixture data. It intercepts all desktop effects, uses a loopback server for Google responses, and opens no local account or application profile. Packaging and local import are separate parent-thread work.

See [validation.json](validation.json) for the build hashes and test receipts.
