# applications-05

Two large Raycast extensions as native Rust process extensions, one module per extension in `src/`.
`kit.rs` holds the screens and forms, `secrets.rs` the encrypted values.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Spiceblow - Sql Database Management (`spiceblow-database`) | `search-database` | The address of a PostgreSQL or MySQL database, entered in the command | Several databases; tables, rows, search and filters, links between tables, inserting, changing, duplicating and deleting rows, a transaction of several changes, CSV export, saved queries and graphs from a question in plain words. |
| Gitpod (`gitpod`) | `open_in_gitpod`, `gitpod_dashboard`, `menubar`, `feedback_form` | An access token of Ona (the new name of Gitpod); for finding repositories also a GitHub token | Workspaces are Ona's environments: list, start, stop, open in an editor, create from a repository, branch, issue or pull request. The menu shows them in the tray. |

Both are for Windows and macOS.

**Height was dropped.** The service was shut down on 24 September 2025. Its site, its API and its sign-in
page end every connection before answering.

## How the database client treats data

- Values reach the server only as bound parameters. Names of tables and columns are quoted.
- Every insert, change and deletion first shows the statement with its values and waits for a second
  action. It then runs once, in a transaction, and is undone if it would touch more than its one row.
- A row can be changed only through a key that identifies it. Without one the extension refuses. It also
  refuses when the row changed after it was shown.
- Searches and queries run in a read-only transaction, so text from the service cannot change data.
- The address with its password is kept with Windows' encryption for the user, or in the login keychain
  on macOS. It is not shown again after saving and is taken out of every error message.

## What Spiceblow's service receives

Questions in plain words, generated queries and graphs use the web service of the original extension, as
the original does. It gets the typed text, the definitions of the tables, error messages of the database,
and for a graph its labels and counts. It never gets the address or password. Browsing, searching by
text and changing rows do not need it, apart from the question whether a licence is required.

## Tests

`tests/test_protocol.py` runs every command against stand-ins: `tests/servers.py` speaks the protocols of
PostgreSQL and MySQL on 127.0.0.1 with SQLite behind them, and the web services are a local server.

`tests/real_postgres.py` is run by hand on a computer with the programs of PostgreSQL 17 or newer; it passed
on the Mac with 17.11. It starts a server of
its own in a temporary folder on a free local port, drives the extension against it and removes it. The
test sandbox of the Mac cannot start one, so it is not a part of the normal run.

## Gaps

- **No real accounts**: Ona, GitHub and hosted databases were tested only with prepared answers. That
  Ona's address is live was checked without an account.
- **macOS keychain**: the code that saves the addresses there was compiled, not run. Tests on the Mac use
  a stand-in, because they may not touch the keychain.
- **Spiceblow**
  - MySQL was tested only against the stand-in; no MySQL server was available.
  - Certificates are always checked, and a server on another computer is asked for encryption. A server
    with its own authority needs `sslrootcert=` in the address, one without encryption `sslmode=disable`.
  - The sign-in with Google is missing. Today the service answers without one. If it ever asks for a
    licence, its own features stop and the rest goes on working.
  - Rows without a key and MySQL tables without transactions can be read, not changed.
  - A list shows at most 200 rows. Long values are cut in lists and read whole for details, copying and
    editing.
  - Links to other tables are actions of a row, and show exactly the linked rows.
- **Gitpod**
  - The interface the original used is gone: its address gives the same empty answer to every question.
    This port uses the one Ona offers today.
  - There is no choice of organization; the one of the token is used. The size of a workspace is matched
    by the name of Ona's class.
  - Finding repositories, branches, issues and pull requests needs the user's own GitHub token, in the new
    setting `githubToken`. The original used Raycast's sign-in.
  - Opening an editor over SSH needs the SSH configuration made by Ona's own command line program.
  - Without an Ona token a context opens Ona's page in the browser, which asks for the rest itself. The
    settings for the editor then have no effect.
  - A comparison of branches is counted from the side of the branch, so the total number of commits is
    left out. Every repository with a `.gitpod.yml` carries a mark, not only some of them.
  - Feedback goes to the authors of the original extension. Really sending one was not tried.
  - Tezbar never runs a menu command by its `interval`. The menu updates itself every five minutes after it
    was opened once. After a restart of Tezbar it has no token until any command of the extension runs.
