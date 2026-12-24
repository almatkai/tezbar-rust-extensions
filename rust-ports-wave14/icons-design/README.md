# icons-design

Ten Raycast extensions as native Rust. `src/shared.rs` holds what they have in common: cached
catalogs and files, SVG preparation, the stack of screens, paging and saving.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| lucide-animated | `search-icons` | none | Copies the TSX source and the install command for pnpm, npm, yarn or bun; the choice is remembered. |
| bootstrap-icons | `search-bootstrap-icons` | none; AI suggestions use the AI set up in Tezbar | Five copy forms, the preferred one first. AI answers are checked against the real icon list. |
| lobehub-icons | `search-icons` | none | SVG, PNG and avatar files. "Show All Variants" lists every version of a logo. |
| selfh-st-icons | `icons` | none | PNG, WebP and SVG in standard, light and dark versions. Preferences are a form inside the command. |
| soaring-symbols | `browse-airlines`, `browse-alliances`, `airline-info` | none | Marks for light and dark backgrounds, older marks by period, and facts about airlines. |
| fontshare | `search-fonts`, `search-pairings`, `preview-text` | none | Previews are drawn from the font files. Downloads go to Downloads; a Mac also gets "Install". |
| figma-shortcuts | `search-shortcuts` | none | Works offline. Switches between Mac and Windows keys. |
| sanity-icons | `index` | none | Reads Sanity's public icon dataset, because the folder the original read no longer exists. |
| noun-project | `index` | API key and secret | Copies as image, inline image, SVG, React or Vue, and downloads SVG or PNG. |
| brand-fetch | `index` | API key for brand assets; search works without one | Logos, images, colors and fonts of a brand. |

Lists and files are downloaded when needed and kept in the extension's data folder. When an update
fails, the saved list stays in use. Downloads never replace a file: the second one is `name 2.svg`.

## Checked

- Unit and protocol tests cover every command, its main action, and failure followed by recovery.
- With the real services: the lists and previews of lucide-animated, bootstrap-icons, lobehub-icons,
  selfh-st-icons, sanity-icons, soaring-symbols and fontshare, one download each from the last four,
  and Brandfetch search. LobeHub downloads were only tested against a local server.
- Without a real key: a wrong Noun Project key is refused with a clear message. Noun Project results
  and Brandfetch brand assets were only tested against a local server.

## Gaps

- lucide-animated: the grid shows still drawings. The app cannot play the animation.
- noun-project: shows the first page of results that the service returns. The search field filters
  that page, because every request counts against a monthly limit.
- fontshare: "Install" exists only on a Mac, as in the original, and has not been run on a Mac.
  Previews have no kerning, and long pairing texts are cut.
- soaring-symbols: the two Raycast widgets are not commands and were not ported. Countries are shown
  by name, without flag emoji.
- The AI tool of bootstrap-icons was not ported; the command has its own "Suggest Icons with AI".
