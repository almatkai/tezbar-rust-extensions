# developer-tools-12

Twelve Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-12`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `cookie-string-parser` | `index` | None | |
| `gitee` | `my-issues`, `my-repositories`, `notifications`, `search-repositories` | Personal access token | The token is sent in a header, never in an address. |
| `lyne` | `create-horizontal-lines`, `create-vertical-lines`, `create-rectangle` | The app Lyne | macOS only, because Lyne exists only there. |
| `mongodb-objectid` | `convert-objectid-to-timestamp`, `convert-timestamp-to-objectid` | None | |
| `quick-jump` | `search` | The JSON file with the links | Web pages open at once. Anything else names its full address and app and asks first. |
| `sanity` | `search-projects` | `npx sanity login` | Reads the token from the file of the Sanity CLI for each request and keeps no copy. |
| `shopify-theme-resources` | `index` | None | The entries are fetched once from the original's file at a fixed commit. |
| `spring-initializr` | `spring-initializr` | None | Saves the ZIP file under a free name and never replaces one. Every path in the archive is checked first. |
| `strftime-cheatsheet` | `search-format-codes` | None | |
| `uk-bank-holidays` | `index`, `next-holiday` | None | |
| `user-agent` | `parse-user-agent` | None | Reads the selected text. |
| `windmill` | `viewFlows`, `viewScripts`, `viewApps`, `manageWorkspaces` | A workspace with its token | Tokens are encrypted on disk (Windows) or in the keychain (macOS). A run is sent once. |

## Dropped

`deno-deploy` cannot work any more. Seen on 25 December 2026: the addresses that the original calls
(`dash.deno.com/api/…`) only redirect to a new console, `api.deno.com/v1/…` answers 404 for every
path that was tried, and the new API has other tokens and neither organizations nor playgrounds. Deno
has announced that the whole service ends in April 2027.

## How it was tested

The protocol tests use temporary folders, a temporary home folder and a small local server in place
of every service. All tokens are made up, also the one in the file of the Sanity CLI. The test build
cannot reach the real services.

**`user-agent`** has rules of its own. They were compared with ua-parser-js 1.0.42, the version line
the original uses, on the 1,157 different strings of that library's own tests: 1,145 give the same
result in every field, except that the port leaves out a field the library keeps empty. The other twelve differ in small things, for example a maker the library
leaves out, or a headset it gives no model. About 170 strings in the usual forms are part of the unit
tests.

## Gaps

- **Never tried for real:** an account at Gitee, Sanity or Windmill, and the app Lyne. The tests on
  macOS use a file in place of the keychain, so saving a Windmill token there is untested.
- **`uk-bank-holidays`**: `next-holiday` shows its answer when it is started. The original also writes
  it below the command's name twice a day; Tezbar does not run commands by themselves and cannot
  change that text.
- **`mongodb-objectid`**: the local date lacks the name of the time zone in brackets.
- **`cookie-string-parser`**: "Copy Item As Object" copies valid JSON.
- **`quick-jump`**
  - Pictures are shown from `https` addresses and as emoji. The original's built-in pictures, local
    picture files and app icons are replaced by a plain symbol.
  - Addresses that can run code (`javascript:`, `data:`) are refused.
  - The file may have 1 MB, and at most 5,000 links are listed.
- **`windmill`**
  - Values of settings that look private are hidden in "View Workspace Settings".
  - An optional input that is left empty is not sent, so the script uses its own default.
  - "Copy Config to Clipboard" copies the token too, as in the original.
