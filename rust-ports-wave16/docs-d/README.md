# docs-d

Thirteen documentation extensions in one Cargo workspace. Shared code: `src/docs.rs` (saved lists, search,
paging, screens), `src/search.rs` (live search in the Algolia index of a website), `src/feed.rs` (RSS and
Atom), `src/literal.rs` (page lists inside TypeScript files), `src/html.rs` and `src/markdown.rs`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| antd-open-browser | `index` | none | Components with cover picture and description, in English or Chinese. |
| chakra-ui-docs | `get-started`, `styled-system`, `components`, `hooks` | none | Guides and components of version 3 or 2; the choice is kept. |
| figma-learn-companion | `search`, `updates` | none | Search in the Figma help center; release notes as a list and as pages. |
| framer-motion | `index`, `utilities` | none | Pages of motion.dev for React, JavaScript and Vue. `utilities` copies code snippets, offline. |
| helm-docs | `index` | none | Page list and search of the chosen Helm version. |
| inertiajs-documentation | `inertiajs` | none | Page list and search of Inertia.js 1.x, which now lives on laravel.com. |
| laracasts | `laracasts` | none | All series with their episodes. |
| laravel-nova | `nova` | none | Versions 1 to 4, with a version menu and the result limit from the settings. |
| linux-command | `index` | none | Command reference in Chinese, readable inside the app. |
| pestphp-documentation | `pestphp` | none | Page list and search of pestphp.com. |
| radix | `colors`, `primitives`, `themes` | none | Pages with their descriptions. |
| shopify-developer-changelog | `shopify-changelog` | none | Changelog entries as a list and as pages. |
| terraform-doc | `list_providers`, `list_history` | none | Provider, version, page; pages open inside the app and are kept in the history. |

Lists are kept for a day, the Terraform providers for a week. When an update fails, the older copy is shown
with a notice. Every networked command was also run once against the public websites.

## Gaps

- antd-open-browser: the language setting has no default. This port then shows English; the Raycast version
  shows Chinese.
- chakra-ui-docs: version 3 has no pages for `hooks` and `styled-system`, so these two list version 2, as in
  Raycast.
- framer-motion: the Raycast version opens framer.com, which now redirects to motion.dev. This port lists the
  current pages.
- helm-docs: the default of the setting is `master`, which is not a version. It means 3.8.0 here. The search
  for 2.14.0 uses the index of 2.16, as in Raycast.
- inertiajs-documentation: release notes and the pages about adapters, the demo and sponsors no longer exist
  for 1.x and are left out.
- laracasts: the search service of the Raycast version is gone; its host name no longer resolves. This port
  reads the series pages of laracasts.com, so single videos are only listed inside their series.
- laravel-nova: the website dropped the documentation of versions 1 to 3 (HTTP 404). Those pages open as
  copies in the Internet Archive and are marked "Archived copy". The default is still 3.0.
- pestphp-documentation: the setting only offers `v1.x`, but the website has only the current documentation.
- terraform-doc: the first list takes about 80 requests; it took 7 seconds in our run. Providers without a
  GitHub repository have no "Open Raw Doc in Browser".
- Nothing here depends on the platform, but only Windows was tested.
