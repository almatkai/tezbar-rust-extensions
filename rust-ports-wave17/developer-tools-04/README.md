# developer-tools-04

Three large Raycast extensions as native Rust process extensions. One module per extension in `src/`;
`kit.rs` (screens, forms, rows, requests), `secrets.rs` (encrypted values) and `tray.rs` (the menu)
follow the accepted lanes.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Netlify | `search-sites`, `agent-runs`, `build-status`, `search-team-members`, `invite-team-members`, `search-audit-log`, `search-domains`, `find-local-sites`, `search-docs` | Personal access token | Deploys, deployed branches, build hooks and environment variables open from a site; DNS records from a domain. `find-local-sites` needs the folder to search as "Scan path". `search-docs` needs no account. |
| App Store Connect | `appStatus`, `testFlightBuilds`, `testInformation`, `showGroups`, `teamMembers`, `manageTeams` | An API key: Issuer ID, Key ID and the `.p8` file | Every command begins with the form for a key until there is one. Several keys can be kept, team keys and individual keys; `manageTeams` chooses between them. |
| Azure DevOps (slug `ado-search`) | `search-ado-repos`, `my-work-items`, `sprint-work-items`, `search-work-items`, `create-work-item`, `search-ado-pipelines`, `search-my-pull-requests`, `search-my-pbis`, `menu-bar` | Organization, project, personal access token, email address | The organization may be a name or an address. `menu-bar` keeps the open pull requests in the tray and refreshes them every 15 minutes. |

All three are for Windows and macOS. No extension was dropped.

The documentation site of Netlify has no search that a program can use. The extension reads the
Markdown form of every page once in the background, keeps the text in its data folder and searches
there. After a day it asks again, and only changed pages are sent. Titles can be searched at once.

## Questions before an action

- **Netlify**: rolling back, publishing, locking, unlocking and cancelling a deploy; stopping an agent
  run; deleting a variable, hook or DNS record; replacing the values of single contexts with one value;
  registering a domain, with its price and renewal.
- **App Store Connect**: releasing versions, expiring a build, both encryption declarations, taking a
  build away from a group, removing testers, groups, team members, invitations and saved keys.
- **Azure DevOps**: a state that ends the work (closed, done, removed) and any state for several items.

Not asked, because the command or form is itself the request: starting a deploy or build hook,
sending invitations, saving a form, moving one item to another sprint.

A change is sent once and never repeated by itself. When only a part of several changes worked, the
extension says which part and offers only the rest again.

## Tests

`tests/test_protocol.py` runs every command against a local web server. No real account was used. The
API keys in the tests are made for the test, and the signature of the tokens is checked with the
public half. These tests save a private value and need the encryption of the system:
`test_encrypted_*` and the unit test `secrets::tests::saved_text_is_encrypted_and_comes_back`.

## Gaps

- **Not tried with real accounts**: everything that needs a token or key was tested only with prepared
  answers. Of the public documentation of Netlify, the two lists of pages and one page were really
  asked, for their shape. Reading all pages in the background was tested with four prepared ones.
- **macOS keychain**: the code that saves the App Store Connect keys there was compiled, not run. Tests
  on the Mac use a stand-in, because they may not touch the keychain.
- **Raycast AI tools** of these extensions are not part of the port.
- **Netlify**: the widgets are missing, Tezbar has no place for them. `find-local-sites` cannot ask the
  system for the default editor, so it offers the first known editor that is installed, and always the
  folder itself. It looks four folders deep for at most 20 seconds. Secret variables can be created and
  deleted, not edited: Netlify never gives their values back.
- **App Store Connect**: a build list shows the newest 25 builds of a version. When a key sees more than
  30 versions of an app, only the newest 30 can be chosen.
- **Azure DevOps**: the personal access token stays out of the stored menu state, so after a restart of
  Tezbar the menu asks to open any command once. Lists hold at most 1000 work items. Pictures in a
  description are shown up to about 1 MB together.
