# small-links

Nine native Rust ports: short links, one-time notes and small web services. `src/kit.rs` holds what
they share (screens, API answers, questions, rows). It is adapted from `rust-ports-wave14/share-and-mail`.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Antisocials | Open the copied link | None | X links go to xcancel.com, Instagram posts to imginn.com. See "Gaps": xcancel.com is suspended. |
| Orshot | Tweet Screenshot, Website Screenshot | API key and save folder optional | Accepts only PNG and never overwrites a file. |
| rdir | Create Link, Shorten from Clipboard | API key | Filling in from the clipboard and copying the result can be switched off. |
| The Forest Link | Random Site, Walk History, Plant a Website, Open The Forest | None | Keeps the last 100 walks. A walk whose website cannot be read still opens, but is not in the history. |
| Tabstack | Extract, Generate, Research, Automate | API key | Works in the background and can be stopped. Pictures of a page are not loaded in the view; the copied text still has them. |
| NameCrane | Get Balance, Manage Domains | API key | DNS records can be listed, created and deleted; nameservers can be replaced. |
| cl1p | Save, Save Selected | API token | |
| U2L | Shorten, Search Links | API key | Shorten takes what you type, then the selection, then the clipboard. A typed address that is wrong is an error. |
| LinkPilot | Create Secret, Shorten Link | API key that starts with `lp_live_` | A secret is encrypted on this computer. The key is only in the copied link; it is not sent, shown or stored. |

Deleting, clearing the history, replacing nameservers, publishing text, sending a secret and
suggesting a website ask first. Shortening an address does not.

## What was checked

All commands run against a local test server with synthetic clipboard, selection and dialogs. Nothing
was sent to a real service with a key or as a form, and no account was used, so the shape of successful
answers comes from the original source and the public SDKs. On 24 December 2026, public requests without
a key showed that orshot.com, theforest.link and cl1p.net answer, and that the APIs of rdir, Tabstack,
NameCrane, U2L and LinkPilot ask for a key.

## Gaps

- BJ-Share is not ported. It searches a private tracker for copyrighted films, series and games and
  downloads their torrent files. Its entry in `source-pins.json` is still there.
- Antisocials: xcancel.com answered HTTP 451 on 24 December 2026, "service is suspended … until further
  notice", because of legal proceedings. The command says so and opens nothing. It works again when the
  site is back. imginn.com answered a script with a browser check (HTTP 403), so it could not be confirmed.
- NameCrane: the balance does not appear as the subtitle of its command. The command shows it when you run it.
- The Raycast AI tools and the widget of The Forest Link are not ported.
