# Data 03

Rust ports of 5 extensions for test data, credit cards, a password vault, cloud files and ids.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `5devs` | `empresa`, `pessoa`, `endereco`, `veiculo`, `cartao`, `uteis` | None | Made-up Brazilian test data with valid check digits. Addresses come from ViaCEP and IBGE, the rest works offline. |
| `cardpointers` | `search-cards`, `top-cards`, `search-offers`, `top-offers` | None | Public data of CardPointers. The original has no sign-in either. |
| `rclone-raycast` | `list-remotes`, `create-remote`, `run-operation`, `start-daemon` | rclone | Uses your own daemon on `127.0.0.1:5572`, otherwise a private one that ends with the command. |
| `keeper-security` | `my-vault`, `generate-password`, `generate-password-quick`, `generate-passphrase` | Address and API key of Keeper Commander Service Mode, for `my-vault` | The generators work offline. |
| `cuid2-generator` | `generate` | None | 1 to 500 ids of 24 characters. |

No extension was dropped and none is limited to macOS.

## Changes and questions

- rclone: every operation asks first and names the source, the target and what will happen. `sync`
  says that files in the target are deleted, `move` and `movefile` that they are deleted from the
  source. Deleting a remote asks too. "Cancel" is the default answer. An operation is sent once and
  never repeated.
- rclone ignores a flag that it does not know, which could delete files that were meant to be
  excluded. So only flags that rclone lists among its values are offered.
- Keeper: a one-time share asks first.

## Secrets

- Keeper: passwords, codes and hidden fields are shown only after "Show Value". They are not stored,
  and are not part of an address or an error. The API key is sent as a header, over `https://` or to
  this computer only.
- Passwords and passphrases come from the secure random source of the system, without bias.
- **A copied password stays in the clipboard history**, because extensions cannot mark a copy as
  private.
- rclone: passwords and tokens of remotes are not shown, and are sent to rclone in the body of a
  request, never on a command line. The login of the private daemon is new each time and is passed
  in its environment.

## Gaps

- `rclone-raycast`: Tezbar ends the processes of an extension together with its command. So
  `start-daemon` does not start a lasting daemon: it shows or stops a running one and offers the
  command to copy. That command, `rclone rcd --rc-no-auth`, has no login, as the original expects.
  Mounts need your own daemon. Without one, closing the command also ends a running operation.
- `rclone-raycast`: "Reset Form" and the long help texts of the options are left out.
- `cardpointers`: "Open in Browser" and "Copy Link" are left out for offers. The addresses of the
  three offers that were tried did not exist (404). They stay for cards. Links into the CardPointers
  app are offered on macOS only.
- `keeper-security`: the queue of the service must be off. Passwords are generated here and not by
  Commander. The feedback links to Raycast and "Copy Logs" are left out.
- `5devs`: the RG follows the rule of São Paulo; no independent known value was found to test it
  against. If the towns of IBGE cannot be reached, the capital of the state is used and the view says
  so. Generated email addresses use domains of real providers, as in the original: do not send mail
  to them. A copy contains the value as it is shown.

## What was tested

- Unit and protocol tests passed on macOS and on Windows, against local stand-ins for the services
  and for rclone.
- rclone 1.76.1 was also tried on Windows with an empty configuration and scratch folders: remotes,
  sync, copy, delete, excluded files and all 148 offered flags.
- Not tried: a real mount, the browser sign-in of a remote, a real cloud service, a real Keeper
  service, and any of the five extensions in the app itself.
