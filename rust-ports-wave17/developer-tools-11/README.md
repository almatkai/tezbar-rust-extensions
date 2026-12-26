# Developer Tools 11

Rust ports of seven extensions for certificates, Ethereum, secrets, coding agents, Supabase and Storybook. All run on
macOS and Windows; one command of `watchkey` is for macOS only.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `certificate-viewer` | `decode-certificate`, `download-certificate` | None; OpenSSL for the full report | Reads X.509 certificates from the clipboard or from a server. |
| `foundry-cast-cli` | `index` | Foundry's `cast`; an Alchemy API key for commands that ask a node | Forms for 32 commands. The result goes to the clipboard. |
| `watchkey` | `set-key`, `get-key`, `delete-key`, `update-key`, `import-key` | The program `watchkey` | Secrets behind Touch ID, Apple Watch or Windows Hello. `import-key` is for macOS only, because its Windows version cannot import. |
| `orca` | `list-agents`, `agents-summary`, `add-prompt`, `run-prompt`, `ask-bot`, `ask-default-bot`, `list-automations`, `list-projects`, `search-sessions` | The Orca app with its command line, 1.4.265 or later | Agents, saved prompts, bots, automations, projects and past sessions. |
| `supabase` | `list-projects` | Access token of a Supabase account | Projects by organization and their branches. It only reads. |
| `tembo` | `create-task`, `view-tasks`, `menubar-tasks` | API key of a Tembo account | Starts coding tasks and shows them in a list and in the menu bar. |
| `storybook-launcher` | `index` | The address of a published Storybook | Searches components and stories and opens them. |

## Not ported

- `rayterm`: its job is a terminal whose sessions live on after the window closes. For that it starts a helper of its
  own, `raytermd.py`, detached from the extension (`detached: true` and `unref()`). Tezbar ends every process of an
  extension with the command, on purpose. The original does not use tmux or another program that the user runs anyway,
  and the published source does not even contain the helper.

## Behaviour worth knowing

- `certificate-viewer` reads certificates with its own reader, which limits size and depth. The download shows the
  certificate of a server that is not trusted as well, but says so and why. It ends the connection after the handshake
  and sends nothing through it.
- `foundry-cast-cli`: `cast` gets a list of arguments, with all values behind a `--` or tied to their flag, never a line
  for a shell. The node's address, which holds the Alchemy key, travels in the environment. Private keys never reach
  `cast`, which takes them only as arguments: the address and the signature are worked out inside the extension. A
  signature asks first and shows the wallet and the message. No command sends a transaction, as in the original.
- `foundry-cast-cli`: a new wallet is copied but not shown. The search for a vanity wallet asks first and ends after
  four minutes.
- `foundry-cast-cli`: `4byte Event`, `ABI Decode bytes`, `ABI Decode Calldata` and the deployer of `Create2` are called
  with what `cast` accepts; the original passes the wrong command or flag there.
- `watchkey`: a secret goes to the program through its input. It is never an argument, never shown and never kept. A name
  in use asks before its secret is replaced, and so does deleting.
- `orca`: running an automation, starting an agent and sending a question ask first and happen once. When Orca does not
  answer in time, the screen says that it may have happened all the same. Pictures in an answer become links.
- `tembo`: creating a task asks first, because an agent starts on it at once. For the menu bar item the key is kept in
  the login keychain on macOS and in an encrypted file on Windows, until the item is removed.
- `storybook-launcher` starts no programs, and neither does the original. It reads `stories.json` of a Storybook.
- Tokens are password settings and travel only in a header. A redirect is not followed. The example value of
  `AlchemyAPIKey` in the original looked like a real key and is gone.

## Gaps

- Nothing was tried with a real account, node, server on the internet, or with the real `cast`, `orca` and `watchkey`.
  The tests use canned answers, a local server and stand-ins.
- `orca`: `agents-summary` keeps a live line below its name in the original's search. Here it opens the list of agents
  with that line as its title. Saved prompts are listed in `run-prompt` instead of being commands of their own, and the
  address of a browser tab cannot be added to a prompt. Times are those of this computer.
- `orca`: on Windows its usual folder was taken from the way its installer works; another one can be set.
- `certificate-viewer`: the download speaks TLS 1.2 and 1.3 only, and judges trust by Mozilla's list, not by that of the
  system. The full report needs OpenSSL, which macOS and Git for Windows bring along.
- `storybook-launcher`: Storybook 8 and later no longer make `stories.json`. The screen says so.
- `tembo`: the menu bar item is refreshed every ten minutes while Tezbar runs.
