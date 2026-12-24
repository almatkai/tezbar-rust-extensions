# Web links

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Wayback Machine | `open`, `browser`, `save`, `saveMultiple`, `search-pages` | None | Saving asks first, because saved copies are public. Up to 50 pages per list, two at a time. Search continues with the archive's resume key, up to 200 rows. |
| URL Unshortener | `unshorten-url-quick`, `unshorten-url-interactive` | None | At most 20 redirects, followed one at a time. `HEAD` first, `GET` if refused. Page bodies are never read. |
| Short.io | `shorten-link`, `search-links`, `search-links-menu-bar`, `shorten-link-with-domain` | Secret API key | Slug and title go into the one request that creates the link. The menu shows the first 15 links of the default domain. |
| Fastly Domain Search | `domainr` | Fastly API token, Domain Research API turned on | One request per suggestion, at most 40. Answers are kept while the command is open. |
| VirusTotal | `check` | API key | Looks up the hash first. Uploading a file or submitting a new address needs a confirmed dialog. |

## Private addresses

The unshortener resolves every hop itself and refuses it if any address is loopback, private,
link-local, carrier-grade (Tailscale), reserved, or an IPv6 form of one of those. It then
connects to exactly the addresses it checked, without a proxy.

## Gaps

- The macOS code paths, including the script that reads the current tab, are not tested.
- No test used a real Short.io, Fastly or VirusTotal account; those run against a local server.
- `browser` reads the address through Windows UI Automation, because Tezbar has no browser
  extension. It has not been tried with a real browser.
- Commands that open a screen read the selected text while Tezbar is in front. If the other app
  no longer reports its selection, they use the clipboard.
- The unshortener does not follow redirects made by a page's own HTML or JavaScript, and does
  not work on networks that need a proxy.
- VirusTotal uploads stop at 32 MB. Larger files are looked up by hash only.
- After Tezbar restarts, the Short.io menu shows the saved links and has no Refresh entry until
  a Short.io command runs, because the key is not stored with the menu.
- Menu entries have no right-click action; copying and opening are separate entries.
