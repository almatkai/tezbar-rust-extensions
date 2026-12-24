# docs-data

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| numpy-documentation-search | `numpy-docs` | none | Reads numpy.org, or a downloaded docs folder. |
| pandas-documentation-search | `pandas-docs` | none | Reads pandas.pydata.org, or a downloaded docs folder. |
| polars-documentation-search | `polars-docs` | none | Reads docs.pola.rs, or a downloaded docs folder. |
| lapack-blas-documentation-search | `lapack-blas-docs` | none | Lists every routine of the official source repository (2307 on the day of the check) and reads its comments. 30 common routines are built in, for when the list cannot be downloaded. |
| css-tricks | `search-css-tricks` | none | Search, excerpt and full article through the site's public API. |
| planning-center-api-docs | `search-docs` | none | Resources come from the public API description of the version chosen in the settings. |
| roblox-creator-docs | `creator-docs` | none | Pages from the site's published lists; methods and properties from the site's search. |
| badges | `createDynamicBadge`, `createEndpointBadge`, `createSocialBadge`, `createStaticBadge` | none | Each command keeps its last badge. Logos come from Simple Icons. |
| djangopackages | `search-packages` | none | Search, category filter and details. Comparison grids in the results open in the browser. |
| open-props | `search-css-variables`, `search-colors` | none | Reads the CSS files of the current npm release from unpkg. |

Shared code: `src/shared.rs` (stored downloads, common screens), `src/html.rs` (HTML to Markdown),
`src/sphinx.rs` (the three Python libraries).

Downloads are kept in the extension's data folder. When an update fails, the stored copy is shown
together with the reason.

Checked on 2026-12-24 against the real services, with a few read-only requests each: lists, searches
and one or more pages of every extension. The badge pictures themselves were not requested; the
addresses were compared with the documented form.

## Gaps

- **No preview next to the list** for NumPy, pandas, Polars, LAPACK, CSS-Tricks and Django Packages.
  The app does not tell an extension which row is selected, so the page opens with Enter instead.
- **LAPACK/BLAS needs the network** the first time a routine is opened. The original bundled its
  texts, but they are missing from the source copy used for this port. Opened routines are stored for 30 days.
- **Badges has no color picker**, and logos are not chosen in the Simple Icons extension. Colors are
  typed, and the logo list is part of the command.
- **Badges: settings are changed in a form**, because tags in the details pane cannot be clicked.
- **Badges: the message field is missing in Endpoint Badge**, because Shields.io takes the message
  from the endpoint.
- Planning Center guides open in the browser; only resources can be copied as Markdown.
- Roblox methods, properties and events come from the site's search, so they are missing while it
  does not answer. Classes, enums and guides are still found in the stored lists.
- macOS: the code has no platform-specific parts, but it was not tested there.
