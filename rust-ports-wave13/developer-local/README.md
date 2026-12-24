# developer-local

Rust ports of five Raycast extensions for work on the local machine.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| docker | `container_list`, `projects_list`, `image_list` | A running Docker engine. The socket path setting is optional. | Address order: setting, `DOCKER_HOST`, current Docker context, default pipe or socket. Also `tcp://` and TLS. Refreshes every two seconds. Stop, restart and remove ask first. Values that look like credentials are masked in Inspect; Copy Environment gives the real ones. |
| get-ssh-key | `index`, `list` | Public keys in `~/.ssh` | Opens `.pub` files only, and refuses one that holds a private key. |
| cron-description | `index` | None | 5 to 7 fields, names, steps, ranges, `L`, `W`, `#`, `?` and `@daily` style shortcuts. Shows the next four runs in any timezone. |
| gitignore | `gitignore` | Internet access on first use | Downloads the github/gitignore archive and keeps it until Refresh. |
| ping | `index` | None | Runs the system `ping` three times. Translated Windows output is read by its numbers, not its words. |

When both day fields of a cron expression are set, either one is enough for a run. Only `*` and
`?` count as "not set"; some Unix cron versions also treat `*/2` that way.

## Gaps

- macOS code paths (Unix socket, `/sbin/ping`, Finder wording) are written but have not been built or run.
- Docker was tested against a fake engine over a named pipe and TCP, never a real one. TLS connections were not tested against a server.
- Docker contexts that use `ssh://` fall back to the local engine, as upstream does.
- Docker containers are created with the ports that the image exposes; other ports cannot be added.
- Gitignore cannot clear the search text after a selection, because the app only takes it from an extension when a command opens.
