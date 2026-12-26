# Design Tools 02

Rust ports of ten extensions for icons, spacing blocks, WordPress, cubes, cards, 3D prints, chatbots and trading. All
run on macOS and Windows; only the PNG export of `hugeicons-ui` is for macOS alone, as in the original.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `wordpress-icon-finder` | `index` | None | The icons of the WordPress editor by name or keyword. Copies SVG. |
| `remix-icon` | `search` | None | Remix Icon 4.8.0 by category. Copies SVG, React and HTML code, addresses and install commands. |
| `hugeicons-ui` | `browse-hugeicons`, `bookmarks`, `preferences`, `create-folder` | None for the free icons; an own API key for Hugeicons Pro | Copies, pastes or saves SVG and React, Vue and Svelte components in any of the colors. Keeps icons in folders. |
| `pinch-svg` | `grid`, `custom-rectangle` | None | Spacing blocks on a grid of 8 or 5 pixels, and a rectangle of any size, as SVG. |
| `wp-cli-command-explorer` | `wpcli` | None | WP-CLI commands and their subcommands with examples and links to the documentation. |
| `speedcubing` | `four-look-last-layer`, `orientation-of-the-last-layer`, `permutation-of-the-last-layer`, `notation` | None | The algorithms of the last layer with pictures, and what the letters mean. |
| `lotus-mtg-companion` | `searchCards`, `viewRandomCard`, `searchSets` | None | Magic: The Gathering cards, rulings and sets from Scryfall. |
| `thingiverse` | `search-things` | App token of an own app on Thingiverse | Popular things to print, with pictures and numbers. |
| `sitespeakai` | `query` | API token, chatbot ID and visitor ID | Asks the user's own chatbot one question. |
| `risk-reward-calculator` | `index` | None | Position size and risk-reward ratio, updated while typing. |

## Behaviour worth knowing

- Copied SVG and component code equals the original's. Tests compare the output of `pinch-svg` with hashes, and the
  Hugeicons components and the risk calculations with values that the original code printed.
- `speedcubing`: the tables were compared with the original's once and are equal. Tests count the 16, 57 and 21 cases
  and the 36 signs of the notation, so none can go missing or appear twice.
- `wordpress-icon-finder`, `remix-icon`, the free icons of `hugeicons-ui` and `wp-cli-command-explorer` read the data
  files of the original extensions from GitHub, at a fixed commit. They are read as data, never run, and kept after
  the first use. The pictures of `speedcubing` come from the same place.
- `hugeicons-ui`: Pro icons are only asked for with the user's key, which is sent in headers and never in an address.
  They are kept in memory, not on the disk, unless the user saves or bookmarks one. A refused key leads to the free
  icons, and the screen says so. Saved files never replace others.
- `lotus-mtg-companion`: requests wait in one line, 500 ms apart for searches and 100 ms for others, as Scryfall asks.
  They carry the name of the program only.
- `sitespeakai`: a question is sent once. After a failure only "Ask Again" sends it again.
- `risk-reward-calculator`: one comma is a decimal mark (the original reads `1,5` as 1). A number such as `1,234.50`
  is refused, because a wrong guess would change the size of the position.
- API keys and tokens are password settings. Tests check that none is in a view, a host call or a file.

## Licences of the content

None of this content is part of the packages. It is loaded when it is used.

- Remix Icon 4.8.0: Apache License 2.0. The copied addresses name this version, as in the original.
- Hugeicons: the free Stroke Rounded set is under the MIT License. Pro icons need a licence from Hugeicons.
- WordPress icons: GPL. Whoever uses a copied icon has to follow that licence.
- Card data and pictures come from Scryfall, which is not connected with this port. The extension is unofficial Fan
  Content permitted under the Fan Content Policy. Not approved/endorsed by Wizards. Portions of the materials used are
  property of Wizards of the Coast. ©Wizards of the Coast LLC. The original shows no such notice, so the port shows
  none on screen either.

## Gaps

- `hugeicons-ui`, `thingiverse` and `sitespeakai` were never tried with a real key. The tests use canned answers.
- `hugeicons-ui`: the AI tools and the desktop widget of the original are not included. The PNG export was tested with a stand-in for `sips`.
- `hugeicons-ui`: a search shows at most 300 icons. A search of the free set without a match shows nothing; the
  original then lists the whole set. The color "Auto" follows the theme in lists and is grey in the large preview.
- `lotus-mtg-companion`: a search shows at most 1,050 cards. The panel names the set without its symbol, and cards are
  shown as JPEG instead of PNG.
- `thingiverse`: a search shows at most 1,000 things.
- `remix-icon`: "All" loads all categories the first time, which takes longer than one category.
- All but `pinch-svg` and `risk-reward-calculator` need the network, some of them only the first time.
