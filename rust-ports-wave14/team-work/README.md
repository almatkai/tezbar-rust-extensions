# Team work

Rust ports of ten extensions for HR, time tracking, CRM, feedback and form services.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| `bamboohr` | `outToday`, `index`, `ptoCalculator`, `upcomingPto` | API key and subdomain; user ID for `ptoCalculator` | If the company hides the directory, `outToday` still shows the names. |
| `clockodo` | `start-clock`, `stop-clock`, `get-recent-entries`, `week-overview`, `open-reports`, `open-my-timetable`, `open-my-report`, `clear-caches` | Account email and API token | Projects, customers and services are kept for 12 hours. A week runs from Sunday to Saturday. |
| `timely` | `timely`, `create-project` | Client ID and secret of an own Timely application, then a sign-in | See "Timely sign-in". |
| `teamwork` | `search-tasks`, `timer-menu-bar`, `pause-timer`, `resume-timer`, `stop-timer` | Site URL and API token | `timer-menu-bar` is a menu bar item, renewed every 30 seconds and after each timer command. |
| `twenty` | `create-object-record` | API key; address of an own server | The form is made from the fields of the object. |
| `featurebase` | `manage-changelogs`, `manage-help-center`, `manage-feedback`, `manage-users` | Subdomain and API key | The chosen state (published or draft) is remembered. |
| `tally` | `forms`, `workspaces` | API token | An existing form password is never shown. An empty field keeps it. |
| `formizee` | `search-forms`, `search-keys` | API key | |
| `youform` | `forms` | API token | Forms, blocks and submissions. |
| `apify` | `actors`, `runs` | API token | Reads only. Newest runs first. |

## Changes to a service

- Deleting, stopping a clock or timer, everything created in Featurebase, and changing the status of
  a Tally form or closing it ask first. The rest is sent when the user submits a form or picks the action.
- A change is sent once. Only reads are repeated, once, after HTTP 429, 502, 503 or 504.
- If no answer arrives, the message says that the change may still have happened.

## Timely sign-in

The original returns to Raycast through a Raycast web page. Here the user opens the sign-in page
from a form, allows access and pastes the code, or the address of the page they end up on. The form
suggests `urn:ietf:wg:oauth:2.0:oob`; any other callback address works if the user's Timely
application has the same one.

## Secrets

- No token is shown, logged or put into a menu bar lease.
- The Timely tokens and the Teamwork settings of the menu bar item must outlive a restart. They are
  encrypted for the current user (DPAPI) on Windows and kept in the Keychain on macOS.

## Gaps

- Tested against the local fixture server only, never with a real account. Without credentials, the
  APIs of all ten services answered.
- macOS code is included but was not compiled or run.
- `timely`: the documentation does not say whether Timely accepts the suggested callback address. If
  it does not, the user has to register another one. Only the first account of a user is used, as in
  the original.
- `twenty`: dates, numbers, currencies, addresses, phone numbers, switches and relations are not in
  the form, as in the original. The form lists what is left out.
- `formizee`: the API does not return the text of a new key, so it cannot be shown or copied.
- `tally`: the documentation does not say whether settings missing from a change are kept. The
  extension sends the same seven settings as the original.
- `bamboohr`: the original shows a summary next to its commands in the launcher. Tezbar cannot do that,
  so it is shown in the command itself.
- `clockodo`: the AI tools of the original are not included.
