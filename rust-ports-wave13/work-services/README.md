# work-services

Checked on Windows with unit tests and with protocol tests against a synthetic host and a local
fake server. No request was made with a real account, and macOS is untested.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| calendly | `calendly`, `upcoming-meetings`, `event-types`, `book-meeting` | Personal access token (new `accessToken` preference) | Asks before it cancels or books, and checks the slot again before booking. |
| harvest | `new`, `listTimeEntries`, `listFavorites`, `stopTimer`, `toggleTimer`, `menu-bar` | Personal access token and account ID | Entries across midnight count in full. A timer from an earlier day is shown above today's entries. Asks before it deletes; stopping your own timer needs no question. |
| reclaim-ai | `notifications`, `quick-task`, `my-calendar`, `task-form`, `scheduling-links`, `list-tasks` | API key | Works with classic tasks and with the task pool of Reclaim 2.0. |
| typefully | `create-draft`, `drafts`, `view-scheduled`, `view-posted`, `social-sets` | API key | Asks before it publishes, schedules or deletes. A plain draft is saved without a question. |
| parcel | `my-deliveries`, `add-delivery` | API key (Parcel Premium) | |

Forms keep what was typed when saving fails. Times are in the computer's time zone. Keys are sent
only to their own service and are never stored by the extensions.

`menu-bar` and `notifications` put a menu in the menu bar or system tray and update it every
minute. "Turn Off Menu" removes it.

## Gaps

- Calendly: signing in through Raycast's OAuth proxy is replaced by a personal access token.
- Calendly: invitees are booked with the time zone of your Calendly account. At most 100 upcoming
  meetings are shown, with the first invitee of each.
- Harvest and Reclaim menus: the token is never stored outside the settings, and Tezbar does not
  pass preferences when it restores a menu. After a restart the menu therefore asks you to open one
  command of the extension first. Tested with the synthetic host only.
- Windows does not show text beside a tray icon; the running time and next event are in the tooltip.
- Harvest: the desktop app is not detected. "Open Harvest Website" is always used.
- Reclaim: the calendar and task lists stop at 150 rows per group, the menu at 16 events. Snooze, time and
  priority choices open as their own screens instead of submenus.
- Typefully: an unfinished form is not kept after closing the window. Copied image files must be
  chosen in the Images field; copied pictures can be attached directly. Lists show the latest 50 drafts.
- Typefully: if the connection breaks while saving, the post may exist already. The message says so
  and nothing is sent again.
- Parcel: the language of tracking texts for a new delivery follows `LANG`, so on Windows it is
  normally English.
- Drafts, favorites and other data from the Raycast versions are not taken over.
- The upstream AI tools are not ported.
