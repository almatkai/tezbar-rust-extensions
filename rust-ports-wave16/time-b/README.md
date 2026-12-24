# time-b

Thirteen extensions about time, dates and numbers. All of them run on Windows and macOS; only
Sun/Moon Times uses the network, and nothing needs an account or a key.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| life-progress | `life-progress`, `life-progress-menubar` | Birthday (default 1995-01-01) | Progress of day, week, month, year and an 80-year life; saved countdown dates. An unusable birthday is reported and the default is used. |
| metronome | `index` | none | Tempo 1 to 499, accent on every nth click. Clicks are generated as sound files of about a minute. Closing the command ends them. |
| moon-phrase | `info`, `menu-bar` | none | Phase and lit part are calculated from the present positions of Sun and Moon. |
| numpad | `index` | none | Keys build a text; Finish copies and pastes it. Saved values are in the dropdown. |
| sun-moon-times | `index` | none | City search in the GeoNames data at public.opendatasoft.com. All times are calculated here, also for polar days. Favorites, any date from 1800 to 2200. |
| time-converter | `convert` | Usual places, format | English times, dates and spans. Copies and pastes the result. |
| time-logger | `gcalTimeLogger` | Optional calendar template | Opens Google Calendar with the event filled in; the user saves it there. The time is kept if the page cannot be opened. |
| time-teller | `index` | AI only for unusual phrases | Common phrases are read without AI. |
| time-until-i-do | `index` | Date and name (required) | Redrawn every second. The date may have a time. |
| unix-timestamp-converter | `convert-timestamp`, `generate-timestamp` | none | Five countries and formats; seconds or milliseconds. Follows summer time in the USA. |
| vat-calculator | `vat`, `noview`, `noviewnet` | VAT rate (default 16) | The amount may be a calculation; it is evaluated by a small parser of its own. |
| week-number | `week-number`, `find-week-number` | First day of the week | Monday gives ISO weeks. For Sunday and Saturday, week 1 starts on the first such day of the year. |
| work-time-countdown | `index` | Working hours | Icon turns yellow, orange and red in the last three hours. |

The menu-bar commands add an item that is redrawn every minute, returns after a restart and has
"Remove This Item". `tray_icons.py` draws their icons.

## Different from the originals on purpose

- time-converter: an unknown place is marked in the form with suggestions, and nothing is pasted.
  The original pasted a warning among the times.
- time-converter and time-teller read English through one parser (`src/when.rs`) that names the word
  it does not know. Abbreviations such as EST follow summer time.
- time-teller asks AI only after Enter, not while typing.
- vat-calculator: a wrong calculation gives a message, not 0.00.
- work-time-countdown: outside working hours the item stays without a countdown; the original hid it.
- life-progress: paychecks and weekends are the remaining ones; the original showed past ones under
  "You may be able to".

## Gaps

- No click of the metronome has been heard. Tests check the generated sound files and when they
  would play; the Windows call (`PlaySoundW`) and `afplay` on macOS still need one manual try. Between
  two files the rhythm can shift by a few milliseconds.
- On macOS the unit and protocol tests passed in a sandbox, with stand-ins for the clipboard, the keychain and other programs; nothing was tried in the app itself, with the real keychain or with a real account.
- Windows shows no text next to an icon in the notification area. The text is in the tooltip and the
  menu; for week-number the icon setting "Number" shows the week itself.
- Dates are typed as 2027-03-31 because Tezbar has no calendar for date fields.
- Sunrise and moonrise were compared with published times for four places and agree within two minutes.
  Mountains and height above sea level are not considered.
- The link to timeanddate.com is built from the GeoNames names, so for some cities the page may not exist.
- Data saved in Raycast is not imported.
- Raycast AI tools and the widgets of life-progress are not ported.
