# media-02

Seven Raycast extensions as native Rust executables. `src/shared.rs` holds the screens, rows, menus,
the cache and file helpers, `citations.rs` the citation styles of arXiv, `s3.rs` the signed upload of
Imageflow, `tray.rs` the menu, `sportssync/` one file per kind of screen.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| arxiv | `index`, `select-citation-style` | none | Seven citation styles and BibTeX. |
| goodreads | `search-books-page`, `search-people-page` | none | Reads the public pages of Goodreads, which has no public API. Keeps the ten books viewed last. |
| image-flow | `process-image`, `process-file`, `process-all` | a workflow file (YAML); a TinyPNG key and S3 access for the steps that use them | Asks before it replaces, renames or uploads files. |
| iptv | `index` | none | Channel lists of the iptv-org project; see below. |
| pika | `openFromURL`, `openImage` | none | Asks before it uploads a picture to pika.style. |
| sportssync | scores, standings and news of seven sports, `favorite-team-dashboard`, `live-scores-menubar` | favorite sport, league and team for the last two | Uses the addresses behind espn.com, which ESPN does not document. |
| tabler | `index` | none | Saves drawings in the Downloads folder. |

All of them run on macOS and Windows.

## Where the channels of iptv come from

The original and the port load `https://iptv-org.github.io/iptv/categories/<category>.m3u`. The iptv-org
project hosts no video. It collects links that users submit, says that to its knowledge the rights holders
made them public on purpose, and takes complaints as issues on GitHub. Nobody checks each link, so single
channels may be there without permission. The list of the category XXX was empty in December 2026.

## Differences from the originals

- **sportssync**: football plays are read from the drives, because ESPN no longer sends them separately. Box
  scores find their figures by name instead of position. The game in the menu bar is remembered by its id, so
  it stays the same when ESPN reorders the games. ESPN gives no overall record for NBA teams, so it is made
  from wins and losses. Cancelled games show ESPN's own word instead of "Postponed".
  The tracker of the dashboard shows the parts that loaded when one of them fails.
- **iptv**: country flags work with today's channel ids, such as `2GB.au@SD`.
- **image-flow**: a failed workflow can be tried again from its page.
- Tezbar shows the facts at the end of a row as plain text, so colors became signs such as 🟢 and 🏆.

## Gaps

- **image-flow** takes a copied picture, but not a picture *file* that was copied. Select the file instead.
- **sportssync**: the soccer schedule of a team has only the games ESPN sends, which may be only past ones.
- **sportssync**: the README of the original names GPLv3 while its `package.json` and the Raycast repository say MIT.
- **Not tried with the real service**: the search and the people pages of Goodreads and the feed of arXiv
  (Goodreads dropped the connection and arXiv answered HTTP 429 while this was written), TinyPNG, S3, and the
  upload to Pika. They ran against local answers in the shapes the originals expect. No live game was on at
  ESPN, so running games were only seen in made-up answers.

## Checks

`python rust-ports-wave17/tools/remote.py media-02` printed `media-02 PASSED` on 2026-12-25: 64 unit tests and
13 protocol tests on both macOS and Windows. Saved real answers of ESPN, tabler.io and iptv-org and one real
book page of Goodreads were also run through the ports once on macOS. The packages have not been imported
into Tezbar itself.
