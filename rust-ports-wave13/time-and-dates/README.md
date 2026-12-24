# time-and-dates

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| timezone-buddy | `timezone-buddy`, `timezone-buddy-menubar` | none | People with their local time; add, edit, sort, import, shift by hours. Pictures come from unavatar.io when a handle is given. |
| team-time | `manageTimeZones`, `editTimeZoneLabel`, `teamTimeOverview`, `teamTimeMenuBar` | none | The zone list comes from IANA and is kept for 60 days; without a network the built-in zones are listed. More cities come from Open-Meteo. |
| upcoming-holidays | `index` | none | Nager.Date. Pinned countries load at once, others on Enter. |
| adhan-time | `adhan-search`, `adhan` | city and country | Times are fetched from Aladhan, not calculated, and shown in the city's own time zone. |
| remember-the-date | `index`, `list`, `menu-bar`, `up-next` | none | One-time, weekly, monthly and yearly dates. 29 February falls on the 28th in other years. |

`src/clock.rs` supplies the time and the zone, `src/tray.rs` the menu items and `src/kit.rs` the
stores and forms. Tests set the time through a file, which only the fixture build reads. All
answers in the tests are invented. A store that cannot be read is left as it is, with a message.

Windows can name a zone that no longer fits its own clock: "Central Asia Standard Time" (UTC+6)
is reported as Asia/Almaty, which is UTC+5 since 2024. The computer's clock then decides.

Checked by hand on 2026-12-23, one or two requests each: Aladhan, Nager.Date (countries and holidays),
Open-Meteo and the two IANA files.

## Gaps

- **`teamTimeOverview` and `up-next` do not update by themselves.** The app does not run commands
  at intervals or change the text next to a command, so both show their result when run.
- Windows shows no text next to a notification-area icon. It is in the tooltip and the menu.
- Prayer times were not compared with other published tables; they are shown as Aladhan sends
  them. The countdown is in minutes, not seconds.
- Time zones in Timezone Buddy are typed (a city name is enough), because the app's dropdown has
  no search. Times there are always in 24-hour form.
- Dates are typed as YYYY-MM-DD, and Remember the Date offers a shorter list of icons.
- Data saved in Raycast is not imported. Timezone Buddy can import a list as text.
- AI tools are not ported.
- macOS was not tested. The menu items were tested with a synthetic host, not on a real screen.
