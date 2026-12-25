# documentation-01

Nine extensions that search documentation, translate, or ask a chatbot, for Windows and macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| DocSearch | 45, one per site, from `antd` to `pinia` | None | Asks the search index of each site with the public key of that site. The chosen version or language is remembered per command. |
| DeepWiki | `open-deepwiki`, `search-deepwiki`, `crawl-deepwiki-docs` | None | Takes `owner/repository`, an address, or the page in the front browser window. Keeps the last 100 opened repositories. |
| Statamic Documentation Search | `statamic` | None | The version is remembered. |
| Parrot Translate | `parrot` | Two languages, and the App ID and App Key of an own Youdao application | `>` copies as camelCase, `>>` as UPPER_CASE. Reads texts aloud. |
| Shopify Liquid Documentation | `index` | None | Tags, filters and objects from the data that Shopify publishes, loaded once a day. |
| HTTP MIME Types | `index` | None | The list is `mime-db`, loaded once in 30 days. |
| Raycast Manual | `search-raycast-manual` | None | Pages can be read in Tezbar and copied as Markdown. |
| MLDocs | `tf`, `torch`, `pandas`, `sklearn`, `numpy`, `matplotlib`, `seaborn`, `statsmodels` | None | Finds functions by name, also with a typing mistake. The list is loaded once in five days. |
| Chatwith | `ask` | API key and chatbot ID of a Chatwith account | Sends a question only on opening and on a click, because a question can start automations. |

A list that was loaded before stays usable when its site does not answer.

## Dropped

- **Ghost Docs**: the original is a stub. Its only source file shows a notice that the extension is deprecated and that its search data is no longer available.

## Services

Checked with a few public read-only requests on 25 December 2026.

- **DocSearch**: 72 of the 78 indexes of the original answered with results. The other six:
  - GitBook, Raycast and both of Next.js: the host names of the indexes no longer exist. These commands search the page lists (`llms.txt`) that the sites publish.
  - RSSHub: its server answers with error 530, and the site has no page list.
  - Bootstrap: the index answers but has nothing for version 5.3. The command searches version 5.2, the newest one it has.
- **DeepWiki**: `deepwiki.com` answers programs with a browser check, so its pages cannot be read as the original does. DeepWiki's public server for programs, `mcp.deepwiki.com`, sends the same documentation without an account. The search for repositories answers.
- **Youdao** answered a signed request with code 108, unknown App ID, for the application that comes with the original. That application no longer works, so users need their own.
- **MLDocs**: the newer list has no TensorFlow. The `tf` command reads the older list, which has it.
- **Chatwith** answers and rejects a made-up key. No public description of its answers was found.
- Statamic, the Raycast Manual, the Shopify data and `mime-db` answer.

## Differences from the original

- **DocSearch** and **Statamic** show a failure in the list and offer to open the documentation in the browser.
- **DeepWiki** heads each copied page with its title, not with its address. The action "Open DeepWiki Page Command" is left out, because "Open in DeepWiki" opens the same page.
- **Statamic** without a search lists what the index gives for an empty search. The original has a list of pages in its code.
- **Shopify** reads Shopify's current data. The original has a copy from its release. Five short texts about basics are written for this extension.
- **HTTP MIME Types** has own short descriptions for about 70 common types; the others have none.
- **Parrot Translate** waits at most 300 ms before it sends a text; the setting allows 600 ms.

## Gaps

- **RSSHub** search does not work until its server is back.
- **Raycast Manual** lacks one page that the published list does not have, "Getting Started with Teams".
- **Parrot Translate** was tested with a stand-in server. No real translation was seen, because that needs a Youdao application. From the computer used for the checks Youdao answered over HTTP, but every request over HTTPS timed out; the extension uses HTTPS like the original.
- **Parrot Translate** opens only Eudic as a dictionary app, like the original. On Windows it uses the older voices (SAPI 5) and says so when a language has none. Real speech was compiled but not tried.
- **Chatwith** was not tried with a real account.
- **DeepWiki** reads the current page of a real browser with the code of the `productivity-01` lane; the tests use a made-up address.
- The real clipboard, pasting and the look of the screens in Tezbar were not checked.
