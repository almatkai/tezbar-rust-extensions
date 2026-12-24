# Connected services

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| Discord | `sendMessage`, `addWebhook` | A channel webhook address | Only webhook addresses on Discord's hosts are accepted. They are stored encrypted and shown as the last 4 digits of the webhook id. Sending asks first. `@everyone`, `@here` and role mentions notify nobody unless the switch in the form is on. |
| Hue | `controlLights`, `controlGroups`, `setScene`, `toggleAllLights` | Press the button on the bridge once | See "Hue certificates". The bridge is found through `discovery.meethue.com`, then on the local network. |
| Stripe | `manage-profiles`, `fill-checkout`, `balance-transactions`, `balance`, `charges`, `connected-accounts`, `events`, `payment-intents`, `create-a-new-invoice`, `create-a-new-payment`, `create-a-new-product`, `create-a-new-subscription`, `manage-customers`, `create-coupon`, `create-coupon-quick`, `create-payment-link` | A live or test secret key, or a restricted one | Amounts are integers in the currency's own unit and are never rounded. Coupons, payment links, refunds and cancellations ask first, name the account and mode, and carry an idempotency key that stays the same when the answer was lost. |
| WakaTime | `summary`, `coding-insights`, `leaderboard`, `private-leaderboards`, `today-summary` | A secret API key or token | Own servers work, also over `http`. `today-summary` keeps today's total in the tray and updates it every minute. |
| Miro | `create-board`, `list-boards`, `list-recent-boards` | An access token of your own Miro app | Invitations, removals and deletions ask first. |

Private values are encrypted with the Windows user's key (DPAPI), or kept in the login keychain on macOS.

## Hue certificates

A bridge shows a certificate for its own id, not for an address. The port replaces the host
name check with two others: the certificate must chain to one of the two root certificates that
Philips and Signify publish, and its subject must be the id of the linked bridge. If the id is
not known yet, the first certificate that passes the root check sets it, and it is saved with
the link. Self-signed certificates of bridges with very old software are refused.

## What was tested

Protocol tests against the local fixture server cover every command and its main action, and
unit tests cover the calculations. The certificate check ran against a local TLS server with
certificates made for the tests: the right bridge, another bridge, an unknown root and a
self-signed certificate. The search on the local network ran against a local responder.

Not tested: a real bridge, any real account, real key presses, real tray items, and macOS.

## Gaps

- Miro: the original sign-in goes through a server that only serves Raycast. The new setting
  `accessToken` replaces it.
- WakaTime: signing in with WakaTime is not available for the same reason; a key is needed.
- WakaTime: the tray keeps the key it was started with. Run `today-summary` again after
  changing the key. Windows shows the total in the tooltip and the menu, not as text.
- WakaTime: charts are drawn as text.
- Hue: the subtitle of `toggleAllLights` does not show the current state, and the command does
  not run on a timer.
- Stripe: lists show the latest 100 entries. Customer lists load up to 100; search finds others.
- Stripe: a refund of the last subscription payment needs an invoice that names its charge.
- AI tools and widgets of the originals are not part of the port.
