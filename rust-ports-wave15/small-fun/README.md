# small-fun

Ten small Raycast extensions in native Rust. No account or key is needed for any of them.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| tabletop-dice-roller | `dice-roll` | none | Sums such as `2d6 + 1d4 * 2`. Copies the result. The history lasts while the command is open. |
| dice-tiles | `index` | none | The game with health, rewards, wins and losses. Only the score is saved. |
| rollcast | `index` | optional: copy every result | `2d20`, `d8`, `:adv` and `:dis`. Shows up to 100 rolls; all of them count. |
| xkcd-password-generator | `index` | connection for the first use | Gets the word list from eff.org once and keeps it. |
| dinopass | `simple-password`, `strong-password` | connection | Gets the password from dinopass.com and copies it. The notice does not show it. |
| rubiks-cube-timer | `rubiks-cube-timer` | optional: cube, precision, inspection | Scrambles, averages, csTimer import and export. Asks before it removes saved solves. |
| number-to-stacks | `number-to-stacks` | none | Stacks of 64 or 16. Remembers the size. |
| party-parrot | `index` | connection for the first use | Gets ten text frames from the parrot.live repository on GitHub once and keeps them. |
| equation-solver | `equation-solver` | none | Linear and quadratic equations with exact fractions, with steps. |
| nterm-calculator | `nterm-calculator` | none | Tables for an N-term or for a score. Copies the table as CSV. |

Dice, scrambles and passwords use the random source of the system, without modulo bias
(`src/random.rs`).

## Checked

`python rust-ports-wave15/tools/verify.py small-fun` on Windows. The protocol tests use a local
server and synthetic clipboard, dialog and file manager calls. One request each to DinoPass (both
kinds), the EFF list and the first parrot frame confirmed that the services answer.

## Gaps

- Copied passwords are not marked as private, because the host has no clipboard write for that. A
  clipboard history can keep them.
- equation-solver: an example opens as its own screen and does not fill the search field.
- nterm-calculator: the host cannot select a row, so a search for a value moves the table to start
  there and lists the lower values after it.
- rubiks-cube-timer: the notation guide is text without pictures. The time is taken when the key
  press reaches the extension.
- dice-tiles: tiles use Ctrl/Cmd + digit instead of Shift + digit.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
