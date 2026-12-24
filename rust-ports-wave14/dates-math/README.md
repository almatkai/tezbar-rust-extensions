# dates-math

Rust ports of ten Raycast extensions for dates and calculations.

| Extension | Commands | Setup | Notes |
| --- | --- | --- | --- |
| bed-time-calculator | `sleep-now`, `sleep-at`, `wake-up-at` | None | A time can also be typed in the search box: `7:30 AM`, `0730`, `half past 7`, `in 2 hours`. `sleep-now` refreshes every minute. |
| nepali-calendar | `index` | None | Years 2000 to 2090 BS, English or Nepali. Today is the day in Nepal. |
| vietnamese-calendar | `view-calendar`, `view-events`, `convert-date` | None | Years 1800 to 2199. Leap months are shown and converted. |
| date-inserter | `insert-date` | None | Uses date-fns patterns in 11 languages. The search box takes `2026-12-31`, `31/12/2026`, `+7` or `tomorrow`. |
| dated-folder | `create-dated-folder` | None; terminal and parent folder can be chosen | On Windows it opens the default terminal of the system settings, otherwise Windows PowerShell. |
| real-calc | `update-value-by-index`, `get-adjustment-factors` | None | Monthly rates come from the Central Bank of Brazil. Old currencies are converted to reais. |
| yield-calculator | `yield-calculator` | None | Growth chart for an APY or an APR. |
| unsure-calc | `calc` | None | Exact bounds, a simulated range and a histogram. |
| qalc | `qalc` | The program qalc. On Windows, "Install Qalc" gets it | The installer downloads Qalculate! 5.12.0 from GitHub, checks its SHA-256 and unpacks it into the extension's data folder. |
| graphcalc | `index` | None | Zoom, movement, six themes, history. The image can be copied, pasted or saved to Downloads. |

## What was tested

On Windows: 58 unit tests, 26 protocol tests against a local server and temporary folders, and the
import of all ten packages into Tezbar beta.35.

Also tried by hand with test builds:

- real-calc: the live service answered for all five price indices.
- qalc: the installer unpacked the real 69 MB archive, served by a local server. The installed
  program then answered 14 expressions.

Not tested: opening a real terminal window (tests write the start down instead), pasting into another
app, the download of qalc from GitHub inside the extension, and macOS. One protocol test runs only on
macOS and was skipped.

## Gaps

- qalc: every expression is a new run, so `ans` and variables are not kept between expressions. The
  exchange rates are updated only with "Update Exchange Rates".
- yield-calculator: the balance appears after "Show Growth", not while typing.
- real-calc: the dates are typed, for example `31/12/2020`; the app shows date fields as text fields.
- "Replace Input" in qalc and "Paste Expression" in unsure-calc show the new expression, but the text in
  the search field stays; an extension cannot change it.
- dated-folder: an app from the Microsoft Store other than Windows Terminal cannot be chosen, because
  it cannot be started in a folder. A clear message says so.
- graphcalc: one formula at a time, with the variable `x`. Units, matrices and complex numbers of
  math.js are not supported.
- real-calc: months that are not published yet are left out, and the result says so.
