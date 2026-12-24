# Commerce lane

Ten extensions, all for Windows and macOS. `src/kit.rs` holds what they share: a stack of screens,
search, paging, forms, confirmations and failure screens. `src/html.rs` turns HTML into Markdown and
`src/secrets.rs` keeps private values: encrypted files on Windows, the login keychain on macOS.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| paperform | `list-paperforms` | API key | Pins, submissions with answers, 100 rows per page. "Enable/Disable Submissions" appears when `businessApi` is on and asks first. |
| shopify-shop | `browse-shop`, `search` | Store address | Reads the store's public JSON; no key. The chosen collection is remembered per store. |
| woocommerce-quicker | `woocommerce-orders`, `woocommerce-customers`, `woocommerce-products`, `manage-stores` | Stores with REST API keys, added in the extension | Saving checks the keys. A changed address never receives the saved keys. "Local Store" allows http and self-signed certificates for that store only. |
| customer-io | `campaign-list`, `broadcast-list`, `segment-list`, `customer-search` | App API key, workspace ID | Figures for four periods. Pause and resume ask first. |
| docuseal | `search-templates` | Instance address, API key | Cloud (com, eu) or own server. Archive and Remove ask first. |
| subnoto | `upload-document`, `list-workspaces`, `list-envelopes` | Access key, secret key | `src/tunnel.rs` speaks Subnoto's encrypted tunnel (Oak session, Noise NN) and signs requests. |
| paynow | `list-stores`, `list-products`, `list-tags`, `list-orders`, `list-webhooks` | Stores with API keys, added in the extension | Signing secrets of webhooks are dropped on arrival. |
| marble | `view-` and `create-` for posts, authors, categories, tags | API key | An edit sends only the changed fields. Deleting, publishing and changing a published post ask first. |
| sendy | `search-brands`, `check-subscriber-status` | Sendy address, API key | Works with a Sendy on http too. |
| zoho-mail | `accounts`, `domains` | Own Zoho "Self Client" | Nine data centres. Tokens are renewed when they expire. Remote pictures in messages are not loaded. |

## How it was checked

The protocol tests run every command against a local server. `tests/oak.py` is a second, separate
implementation of the Subnoto tunnel and plays the server. No account of any service was used.

Checked against the real services without keys, in December 2026: all APIs with a fixed address
answer; the Subnoto tunnel opens, and an unsigned request inside it gets a readable, encrypted "401".

The production woocommerce-quicker was also run against a self-signed server on 127.0.0.1: refused for a
normal store, accepted for one marked as local.

## Gaps

- **zoho-mail:** Raycast signs in through its own server, which Tezbar cannot use. The user creates a
  free "Self Client" in the Zoho API console and pastes a code once. The form explains the steps.
- **subnoto:** Subnoto's own client also checks a proof that the server runs in a secure enclave. This
  port does not. The connection is still protected by TLS and by the tunnel. The upload form says so.
- **shopify-shop:** the default store, `https://demostore.mock.shop`, no longer has a public catalog
  (404 for `/products.json`, `/collections.json` and `/meta.json`). The default is unchanged; the
  command explains this and offers the settings.
- **customer-io:** the pause and resume calls of the original go to API-triggered broadcasts, while
  the list holds newsletters. "Pause Broadcast" and "Resume Broadcast" say so instead of touching a different
  broadcast that has the same id. Only the US region is supported, as in the original.
- **paperform:** the action that copies a Raycast link to a form is left out.
- **docuseal, paynow, marble, paperform, customer-io, sendy, woocommerce-quicker, zoho-mail:** answers
  to signed-in requests were built from documentation, client libraries and the original source, not
  seen from a real account.
