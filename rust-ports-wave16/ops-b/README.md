# ops-b

Build services, monitoring, incident tools and a few network helpers. Verified on Windows with
`tools/verify.py ops-b`. On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.

| Extension | Commands | Setup needed | Notes |
|---|---|---|---|
| bitrise | builds, apps, start-build, steps | Personal access token | Starting a build shows its number and link. The Step Library is public; the token is not sent there. |
| circle-ci | command-project-search | API token | Projects, then pipelines with their workflows, then jobs. |
| dig | index | None | Asks the DNS servers of the computer directly, over UDP, then TCP for long answers. Takes "example.com mx" or an IP address. |
| grafana | searchDashboards, searchAnnotations, createAnnotation, explore, createSavedQuery, listSavedQueries, pages | Address, service account token | Saved queries stay on this computer. Deleting asks first. |
| jenkins | jenkins | A server, added in the command | Tokens are stored encrypted. Building a job and deleting a server ask first. |
| new-relic | index | User API key, region | Entities by search, plus links to the usual pages. |
| opsgenie | alerts, incidents | API key, site address | Every change of an alert asks first. Atlassian shuts Opsgenie down in April 2027. |
| pagerduty | index, my-incidents, oncall-shifts | User API token | Acknowledging asks first; resolving takes a note in a form. |
| pagespeed | form, pagespeed | None | Uses page-speed.dev and keeps the last ten reports. |
| redis | index, run-command | None for index; server address for run-command | The command list comes from redis.io and is kept until it is reloaded. Commands that delete data or stop the server ask first. |
| sentry | index, releases | Auth token; address if self-hosted | Without an address both sentry.io and de.sentry.io are asked. Assigning asks first. |
| uptime-kuma | index | A login, entered in the command | Speaks Socket.IO over long polling and refreshes every 30 seconds. Only the login token is stored, encrypted. Pausing asks first. |
| web-audit | analyze, info | None | Loads the page and its robots.txt. |

What was checked against the real thing, without an account, with the production executables:

- pagespeed ran a report for example.com, web-audit loaded example.com, redis showed the command list
  and a document, and bitrise listed the Step Library.
- dig asked the DNS servers of this computer for A, AAAA and TXT records and for a name that does not exist.
- jenkins refused a server with a self-signed certificate, and reached it with "Unsafe HTTPS" on.
- The APIs of Bitrise, CircleCI, New Relic, Opsgenie (both regions), PagerDuty and Sentry (both
  regions) exist and answer 401 without a key.

Everything else ran against local stand-ins, including DNS, Redis and Uptime Kuma. No request with a
real key was made to any service.

## Gaps

- redis: no TLS and no Unix sockets. The password setting is an ordinary text field, as in the
  original, so Tezbar shows it in the settings.
- redis: a command waits 10 seconds at most, so blocking commands such as `BLPOP key 0` do not work.
- pagespeed: page-speed.dev tests only the start page of a domain.
- jenkins: jobs with parameters cannot be started; the command says so and offers the browser.
- web-audit: pages in an encoding other than UTF-8 show damaged text. Pages that build themselves
  with JavaScript are judged by the HTML that the server sends.
