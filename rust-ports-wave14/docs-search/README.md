# docs-search

Ten documentation extensions in one Cargo workspace. `src/docs.rs` holds what they share: the daily copy of
an index, search, paging and screens. `src/html.rs` and `src/markdown.rs` turn web pages into Markdown.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| svelte-docs | `index`, `cli` | none | Searches the index of svelte.dev. `cli` builds `sv create` and `sv add` commands to copy or paste. |
| prisma-docs-search | `prisma-docs-search` | none | Asks the same public assistant as the Raycast version. Rating an answer asks first. |
| playwright-docs | `playwright-docs` | none | Reads the side menu of playwright.dev, with the API classes. |
| dbt-documentation | `index` | none | Uses the site's own search. Lists the code blocks of a page. |
| sql-reference-search | `sql-lookup` | none | Offline. The entries are our own text, in `src/sql_reference_search/entries.txt`. |
| rust-docs | `search-std` | none | Items of `std`, `core` and `alloc`, with favorites, recent items and the introduction of each page. |
| devenv-docs | `search-devenv-docs` | none | Pages from `devenv.sh/llms.txt`; options with type and default. |
| fumadocs | `search-documentation`, `manage-docs` | none | Reads the page tree of a Fumadocs site. Sources can be added, hidden, deleted and reset. |
| webglossary-search | `search-webglossary` | none | Term list with definitions and related terms; full-text search opens the website. |
| typst-universe | `search-typst-universe` | none | Newest version of each package, its README, and the import or `typst init` line. |

Indexes are kept for a day in the extension's data folder. When an update fails, the older copy is shown
with a notice.

## Gaps

- svelte-docs: the Raycast AI tool is not ported.
- prisma-docs-search: the answer appears when it is complete, not word by word.
- rust-docs: methods are not in the search, because the item lists of doc.rust-lang.org leave them out.
  Typing mistakes are not corrected, because the list is too long.
- devenv-docs: the GitHub folder that the Raycast version reads is gone, so this port reads devenv.sh. The
  `githubToken` preference is kept but not used.
- fumadocs: a site needs a page tree or the standard side menu in its HTML. better-auth.com has neither, for
  example, and shows a message instead.
- typst-universe: pictures stored next to a README are left out, because the package index does not serve them.
- Nothing here depends on the platform, but only Windows was tested.
