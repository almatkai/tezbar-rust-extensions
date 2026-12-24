# package-search

Catalogs and drawings are downloaded at run time and cached in each extension's data folder. A
failed update keeps the saved copy, and Refresh tries again.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| python | `search-pypi`, `python-interpretor` | None to search; Python on `PATH` for the interpreter | Names come from the PyPI copy on DoltHub, as in the original. It answers in 7 to 18 seconds, so the exact match from pypi.org appears first and the list fills in. Package pages come from pypi.org. The interpreter opens in Windows Terminal, or in a console window without it. |
| nixpkgs-search | `index` | None | Uses the website's public read-only login. The index version and the list of supported branches are read from the NixOS repositories, cached for a day and read again when an index is missing. |
| simple-icons | `index` | None; optional GitHub token for release notes; an AI model in Tezbar for AI search | Index and SVG files come from the chosen `simple-icons` npm release through jsDelivr. The release is checked daily. "Open With" saves the SVG in the data folder. |
| phosphor-icons | `search` | None | Catalog and SVG files come from `@phosphor-icons/core`, checked weekly. The version with strokes comes from the project's GitHub repository. |
| openrouter-model-search | `search-openrouter` | None | The model list is cached for a day. Logos are loaded by address from a public icon package. |

Icon grids load 96 at a time, up to 480 per page; the action panel has Next Page and Previous Page.

Besides the fixture tests, each search command was run once against its real public service.

## Gaps

- simple-icons: "Make Badge" builds the shields.io badge itself. An extension cannot open another
  one here, so it does not hand the icon to the Badges extension, and other extensions cannot ask
  for an icon ("Use This Icon").
- simple-icons: AI search runs from its own action when nothing matches, not automatically. It was
  tested only with a synthetic AI answer.
- simple-icons: a newer release loads on the daily check without asking first.
- python: DoltHub's copy can lag behind PyPI; the exact match and the package page are current.
- python: only Markdown descriptions are rendered. Others are shown as plain text.
- macOS code exists (the interpreter opens through Terminal) but was not run.
- The interpreter was tested with synthetic host effects and placeholder programs, not started.
