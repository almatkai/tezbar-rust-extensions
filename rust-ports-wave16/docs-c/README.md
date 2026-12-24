# docs-c

Thirteen documentation searches. All read public websites; none needs an account or a key.

| Extension | Command | Setup | Notes |
| --- | --- | --- | --- |
| apple-developer-docs | `index` | none | Searches developer.apple.com, filters by type, keeps the last 20 opened pages |
| discordjs-documentation | `index` | none | Six packages with members, parameters and examples. The first load of discord.js is a 7 MB file |
| dotnet-docs-search | `index` | none | API browser of Microsoft Learn, one version or all, 25 results at a time up to 500 |
| github-cli-manual | `index` | none | All `gh` commands from the menu of the manual; copies the command too |
| kubernetes-docs | `index` | language | Page titles in 13 languages; "Search the Website" opens the full-text search |
| mui-documentation | `index` | libraries, results per section | Five libraries at once; opens the source folder of a component |
| php-docs | `php` | none | Name lookup of php.net, keeps the last 20 opened pages |
| search-astro-docs | `index` | language | Pages of the menu and full-text results together |
| swift-evolution | `index` | none | Status filter, details panel, reads the full proposal |
| typescript-documentation-search | `index` | none | Search of typescriptlang.org |
| vuejs-documentation | `index` | none | Guide and search for Vue 3 or Vue 2 |
| wcag | `index` | none | The 86 success criteria of WCAG 2.2, by level; reads the full text |
| wordpress-docs | `index` | AI provider, only for "View AI Summary" | Topic feed and name search of developer.wordpress.org combined |

Lists that come as one file (discord.js, `gh`, Kubernetes, Swift, WCAG, the Astro and Vue menus) are
kept for a day. An older copy is shown with a notice when an update fails.

`src/docs.rs`, `src/html.rs` and `src/markdown.rs` started as copies from wave 14's `docs-search`.

## Gaps

- **Kubernetes**: the search service of the original, `kubernetes-io-search.azurewebsites.net`, no
  longer has a DNS entry (checked 2026-12-24). The port searches page titles instead of full text.
- **Astro**: the original's service `a.stro.cc` no longer has a DNS entry, and its other source,
  `raycast.elian.codes`, lists pages that are gone. The port uses docs.astro.build itself.
- **discord.js**: the public docs repository stops at 14.26.3, while npm has 14.29.0. The file
  the original used is frozen at version 13.8 and is not used.
- **MUI**: Joy UI and Base UI are not in the current search index. They come from the last ones that
  have them, so their links open the v8 and v6 websites.
- **WordPress**: "Continue in Chat" is a Raycast feature and is left out. The AI summary was tested
  with a synthetic answer only.
- **WCAG**: criterion 4.1.1 is left out, because WCAG 2.2 removed it.
- Tested on Windows only. Nothing in the code depends on the system.
