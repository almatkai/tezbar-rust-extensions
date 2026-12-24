# design-tools

Thirteen Raycast extensions as native Rust. `src/shared.rs` holds what they have in common: cached
catalogs and files, SVG preparation, the stack of screens, paging and saved entries. `src/color.rs`
reads hex codes and draws color dots. None of the extensions needs an account or a key.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| aspect-raytio | `index`, `resize-from-dimensions` | none | Five common ratios and your own, based on width or height. Deleting asks first. Works offline. |
| catppuccin | `open-docs`, `search-ports`, `search-userstyles`, `search-palette` | none | Colors of all four flavors in five copy forms. Ports and userstyles come from the API of the extension's author. |
| color-studio-picker | `index` | none | Reads the current palette from the Color Studio repository. Starts with a selected hex code. |
| covert-color | `index` | none | HEX, RGB, HSL and CSS names, also half-typed. Works offline. |
| css-gg | `css-gg`, `css-gg-glyphs` | none | Icons by tag, symbols by category. |
| dynamic-font-size | `index` | none | Form for a CSS `clamp()` in px or rem. Works offline. |
| easings | `index`, `add` | none | 24 common curves, your own curves and springs, for CSS, Figma and Motion. Works offline. |
| golden-ratio | `golden-ratio`, `silver-ratio` | none | Four results for each number, one of them an SVG. Works offline. |
| heroicons | `icons` | none | Nine copy and paste forms, the two preferred ones first. |
| mynaui-icons | `index` | none | Line and solid icons; the style is remembered. |
| px-to-rem-converter | `index` | none; the base of 16 px can be changed | Works offline. |
| text-decorator | `decorate-text`, `undecorate-text`, `decorate-text-with-font` | none | 19 Unicode fonts for the selected text, or else for the copied text. Works offline. |
| tints-and-shades | `index` | none | Ten steps to white and to black, as hex codes or JSON. Works offline. |

Lists and drawings are downloaded when needed and kept in the extension's data folder. When an
update fails, the saved list stays in use.

## Checked

- Unit and protocol tests cover every command and its main action, odd input, and for each command
  that uses the network failure followed by recovery.
- With the real services: every networked command was opened, searched and, except for ports, copied
  from, with a synthetic clipboard.
- Pasting, reading a selection and hiding the window were tested only against the synthetic host.

## Gaps

- easings: "View Motion" shows the curve and the positions after equal steps of time. The app cannot
  play an animation.
- css-gg: the pages of single symbols on glyf.app return 404, so the link leads to the character's
  page on compart.com. Symbols are shown as text, therefore smaller than the icons.
- catppuccin: ports without an icon show a dot in their color. So do those whose brand icon was
  removed from Simple Icons, such as Visual Studio Code.
- text-decorator: a command cannot change its own subtitle, so `decorate-text` does not show the
  chosen font there. Before a font was ever chosen it opens the list of fonts. The setting of one
  column shows two, because the app has at least two.
- dynamic-font-size: choosing another unit does not change the numbers by itself, because the app
  sends only the changed field. "Convert Values to the Other Unit" does it.
- color-studio-picker: the palette has changed since the original was made, so some colors differ
  from those of the original.
