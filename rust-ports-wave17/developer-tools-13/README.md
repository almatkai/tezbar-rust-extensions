# developer-tools-13

Ten Raycast extensions as native Rust executables. Check the lane from the repository root with
`python rust-ports-wave17/tools/remote.py developer-tools-13`.

| Extension | Commands | Setup needed | Notes |
| --- | --- | --- | --- |
| `devin` | `sessions`, `create-session` | Devin API key | Creating a session and sending a message ask first, because both use the plan, and are sent once. |
| `elm-search` | `nameSearch`, `typeSearch` | None | |
| `holopin` | `showStickers`, `showBoard` | Username | Works without a key. |
| `httpperf` | `analyze` | None | Measures on a connection of its own. See below. |
| `momentum` | `project-empty`, `project-node`, `project-vite`, `project-react`, `project-vue` | The chosen editor and package manager | Only ever makes a new folder. All steps together have 270 seconds. |
| `oci` | `core`, `email-delivery`, `nosql-database`, `object-storage`, `vault` | `~/.oci/config` with an API key | The file and the private key are read for each request and never kept. Every change asks first and is sent once. |
| `scss-compile` | `cmd_quickCompile`, `cmd_watchCompile` | The program `sass` | Asks once for each CSS file that was there before, and names what will be deleted. |
| `sensible` | `index` | Sensible API key | Names the document and its destination before the upload. At most 50 MB. |
| `typst-symbols` | `index` | None | The table is fetched once from the original's file at a fixed commit. |
| `usememos` | `list-memos`, `open-memos` | Address and token of a Memos server | An AI key is optional. Without one, no memo leaves the server. |

## What `httpperf` counts

- **DNS Lookup**: asking the system for the address of the name.
- **TCP Connection**: opening the connection to the address that answered.
- **TLS Handshake**: agreeing on encryption and checking the certificate. Missing for `http`.
- **Server Processing**: from sending the request to the first byte of the answer.
- **Content Transfer**: from the first to the last byte.

Each redirect is a request of its own with its own row. Headers that the user typed are not sent on to
another host, and a redirect that would repeat a change is not followed.

## Dropped

`nft-search` cannot work any more. Seen on 25 December 2026: the host of the API it calls (Genie) no
longer exists in DNS, and the domain `genie.xyz` itself is for sale.

## How it was tested

The protocol tests use temporary folders, a temporary home folder, a small local server in place of
every service, and stand-ins for `sass`, `npm` and `pnpm`. The test build can reach neither the real
services nor the real programs.

- **`oci`**: the unit tests compare signatures with the ones Oracle publishes in the tests of its Go
  SDK, made with the key printed there. The protocol tests make a new key and check the signature of
  every request with a calculation of their own.
- **`httpperf`**: a unit test measures a real TLS connection to a local server and checks that a
  certificate nobody trusts is refused.
- **`scss-compile`**: the tests see the watching program end with "Stop Watch", with its command and
  with the extension.

## Gaps

- **Never tried for real:** an account at Devin, Oracle Cloud or Sensible, a Memos server, and the
  programs `sass`, `npm`, `yarn`, `pnpm` and `bun`.
- **`devin`**: the messages of a session are loaded by "Show Details", not while moving through the
  list.
- **`httpperf`**: always HTTP/1.1, without a proxy.
- **`momentum`**
  - The two "React SWC" templates are gone, because `create-vite` no longer has them.
  - The rule set the original adds for ESLint is no longer on npm. The port writes the usual
    `eslint.config.mjs` with the recommended rules of ESLint and typescript-eslint, and takes
    TypeScript 6, because typescript-eslint does not support 7 yet.
  - Settings the original shows but never uses are left out.
- **`oci`**
  - Only the root compartment, as in the original.
  - Sign-in with an API key or a session token. Other kinds in the configuration file are refused with
    a message.
  - Tezbar has no concealed text, so "View Secret Contents" shows the value. Nothing is fetched before
    that action.
  - "Create Secret" makes a secret without a value, as the original does.
  - An upload never replaces an object. At most 100 MB.
- **`scss-compile`**: watching ends when the command closes. In the original it went on in the
  background.
- **`usememos`**: the default AI model is `gpt-6-luna`, because OpenAI ends `gpt-4o-mini` in January
  2027.
