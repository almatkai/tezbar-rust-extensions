//! Date Inserter: pick a day in a calendar and paste it in your own format.
use crate::kit::{self, MAIN};
use crate::languages::{self, Language};
use crate::scene::{Anchor, Scene};
use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, Months, NaiveDate, NaiveTime, TimeZone};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FORMATS: &str = "https://date-fns.org/docs/format";
/// Four digits are enough for a year and always fit the picture.
const YEARS: std::ops::RangeInclusive<i32> = 1000..=9999;

struct Settings {
    formats: Vec<String>,
    language: &'static Language,
    monday: bool,
    /// First weekday and the January day in week 1, when numbers are shown.
    weeks: Option<(u32, u32)>,
}

impl Settings {
    fn read(preferences: &Value) -> Self {
        let mut formats = vec![match ui::text(preferences, "format1").trim() {
            "" => "yyyy-MM-dd".to_owned(),
            format => format.to_owned(),
        }];
        formats.extend(Some(ui::text(preferences, "format2").trim().to_owned()).filter(|f| !f.is_empty()));
        let monday = preferences["weekStart"] == "1";
        let weeks = match (ui::text(preferences, "weekNumbers"), monday) {
            ("iso", _) | ("auto", true) => Some((1, 4)),
            ("western", _) | ("auto", false) => Some((0, 1)),
            ("middle-eastern", _) => Some((6, 1)),
            _ => None,
        };
        Self { formats, language: languages::language(ui::text(preferences, "language")), monday, weeks }
    }

    fn write(&self, pattern: &str, day: NaiveDate) -> String {
        languages::write(pattern, &moment(day, NaiveTime::MIN), self.language).unwrap_or_default()
    }
}

/// A day at a time of day, with the offset this computer has then.
fn moment(day: NaiveDate, time: NaiveTime) -> DateTime<FixedOffset> {
    let naive = day.and_time(time);
    let local = Local.from_local_datetime(&naive).earliest().or_else(|| Local.from_local_datetime(&(naive + Duration::hours(1))).earliest());
    local.map_or_else(|| naive.and_utc().fixed_offset(), |at| at.fixed_offset())
}

/// Tests may move today, so that they do not depend on the season.
fn now() -> DateTime<Local> {
    #[cfg(feature = "fixture-network")]
    if let Some(day) = std::env::var("TEZBAR_W14_TODAY").ok().and_then(|day| kit::date(&day)) {
        return moment(day, NaiveTime::from_hms_opt(9, 5, 0).unwrap_or_default()).with_timezone(&Local);
    }
    Local::now()
}

fn iso(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

fn covered(day: Option<NaiveDate>) -> Result<NaiveDate, String> {
    day.filter(|d| YEARS.contains(&d.year())).ok_or_else(|| "Only the years 1000 to 9999 can be used".into())
}

fn chosen(state: &Value) -> NaiveDate {
    kit::date(ui::text(state, "day")).unwrap_or_else(|| now().date_naive())
}

fn shift(day: NaiveDate, months: i64) -> Result<NaiveDate, String> {
    let step = Months::new(u32::try_from(months.unsigned_abs()).unwrap_or(u32::MAX));
    covered(if months < 0 { day.checked_sub_months(step) } else { day.checked_add_months(step) })
}

/// What the search box can say: a date, a day of the shown month, days from today, or a word.
fn understood(query: &str, shown: NaiveDate, today: NaiveDate) -> Option<NaiveDate> {
    let query = query.trim().to_lowercase();
    let day = match query.as_str() {
        "today" => Some(today),
        "tomorrow" => today.succ_opt(),
        "yesterday" => today.pred_opt(),
        _ if query.starts_with(['+', '-']) => {
            let days: i64 = query.get(1..)?.trim().parse().ok().filter(|n: &i64| (0..=4_000_000).contains(n))?;
            today.checked_add_signed(Duration::days(if query.starts_with('-') { -days } else { days }))
        }
        _ if query.len() < 3 => query.parse().ok().and_then(|day| shown.with_day(day)),
        _ => kit::date(&query),
    };
    covered(day).ok()
}

/// The chosen date in the chosen format, with the time the command was opened.
fn output(settings: &Settings, state: &Value, day: NaiveDate) -> Result<String, String> {
    let at = state["format"].as_u64().unwrap_or(0) as usize;
    let pattern = settings.formats.get(at).or(settings.formats.first()).map_or("yyyy-MM-dd", String::as_str);
    let time = NaiveTime::parse_from_str(ui::text(state, "time"), "%H:%M:%S%.3f").unwrap_or_default();
    languages::write(pattern, &moment(day, time), settings.language)
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Faint,
    Today,
    Chosen,
}

fn tile(number: &str, look: Look) -> Value {
    let picture = |dark: bool| {
        let mut scene = Scene::new(96., 76.);
        let (plain, faint) = if dark { (0xf2f2f2, 0x6b6b70) } else { (0x1d1d1f, 0xb4b4ba) };
        let blue = if dark { 0x6ea8ff } else { 0x1f5fd0 };
        let color = match look {
            Look::Plain => plain,
            Look::Faint => faint,
            Look::Today => {
                scene.frame((10., 8.), (76., 60.), 14., blue);
                blue
            }
            Look::Chosen => {
                scene.panel((10., 8.), (76., 60.), 14., 0x2f6fdb);
                0xffffff
            }
        };
        let height = if number.len() > 2 { 20. } else { 30. };
        scene.number(number, (48., 38. - height / 2.), height, Anchor::Middle, color);
        kit::svg_uri(&scene.svg())
    };
    json!({"light": picture(false), "dark": picture(true)})
}

fn grid_item(id: &str, title: &str, subtitle: &str, content: Value, ids: Vec<String>) -> Value {
    ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": subtitle, "content": content, "actionIds": ids}), vec![])
}

fn days(settings: &Settings, state: &mut Value) -> Value {
    let (today, day) = (now().date_naive(), chosen(state));
    let language = settings.language;
    let query = ui::text(state, "query").trim().to_owned();
    let mut view = ui::View::default();
    let written = output(settings, state, day);
    let active = state["format"].as_u64().unwrap_or(0);

    let mut help = vec![];
    if written.is_err() {
        help.push(view.action("Open Date Format Reference", "reference", Value::Null));
        help.push(view.action("Open Settings", "settings", Value::Null));
    }
    let mut common = vec![];
    if settings.formats.len() > 1 {
        for (i, format) in settings.formats.iter().enumerate().filter(|(i, _)| *i as u64 != active) {
            let title = format!("Use Format {}: {}", i + 1, ui::clean_line(format, 60));
            common.push(kit::keyed(&mut view, &title, "format", i as u64, &[MAIN, &(i + 1).to_string()]));
        }
    }
    common.push(kit::keyed(&mut view, "Go to Today", "today", Value::Null, &[MAIN, "t"]));
    common.push(kit::keyed(&mut view, "Go to Month…", "screen", "months", &[MAIN, "m"]));
    common.push(kit::keyed(&mut view, "Go to Year…", "screen", "years", &[MAIN, "y"]));
    for (title, months, keys) in [
        ("Next Month", 1, &[MAIN, "]"][..]),
        ("Previous Month", -1, &[MAIN, "["]),
        ("Next Year", 12, &[MAIN, "shift", "]"]),
        ("Previous Year", -12, &[MAIN, "shift", "["]),
    ] {
        common.push(kit::keyed(&mut view, title, "move", months, keys));
    }
    let mut ids_for = |date: NaiveDate, select: bool| {
        let mut ids = help.clone();
        if help.is_empty() {
            ids.push(view.action("Paste Date", "paste", iso(date)));
            ids.push(kit::keyed(&mut view, "Copy Date", "copy", iso(date), &[MAIN, "shift", "c"]));
        }
        if select {
            ids.push(kit::keyed(&mut view, "Choose Without Pasting", "choose", iso(date), &[MAIN, "return"]));
        }
        ids.extend(common.iter().cloned());
        ids
    };

    let full = settings.write("PPPP", day);
    let (title, heading, note) = match &written {
        Ok(text) => (ui::clean_line(text, 300), "Chosen Date".to_owned(), String::new()),
        Err(error) => ("Invalid date format".to_owned(), format!("Date Format {} is not valid", active + 1), error.clone()),
    };
    let first = grid_item("chosen", &title, &full, tile(&day.day().to_string(), Look::Chosen), ids_for(day, false));
    let mut sections = vec![ui::node("Grid.Section", json!({"title": heading, "subtitle": note}), vec![first])];

    let start = day.with_day(1).unwrap_or(day);
    let begins = if settings.monday { start.weekday().num_days_from_monday() } else { start.weekday().num_days_from_sunday() };
    let page = start.checked_sub_signed(Duration::days(begins.into())).unwrap_or(start);
    let cells: Vec<(NaiveDate, Value)> = page
        .iter_days()
        .take(42)
        .map(|date| {
            let look = match date {
                _ if date == day => Look::Chosen,
                _ if date == today => Look::Today,
                _ if date.month() != day.month() => Look::Faint,
                _ => Look::Plain,
            };
            let ids = if covered(Some(date)).is_ok() { ids_for(date, true) } else { common.clone() };
            (date, grid_item(&iso(date), &settings.write("EEEEEE", date), "", tile(&date.day().to_string(), look), ids))
        })
        .collect();
    let month = settings.write(language.month_title, day);
    match settings.weeks {
        None => sections.push(ui::node("Grid.Section", json!({"title": month}), cells.into_iter().map(|c| c.1).collect())),
        Some((starts, january)) => {
            for week in cells.chunks(7) {
                // The middle day belongs to the week that has most of the row.
                let number = languages::week_of(week[3].0, starts, january).1;
                let title = format!("{} {number}", language.week_label);
                sections.push(ui::node("Grid.Section", json!({"title": title, "subtitle": month}), week.iter().map(|c| c.1.clone()).collect()));
            }
        }
    }
    if !query.is_empty() && understood(&query, day, today).is_none() {
        let hint = "Type a date such as 2026-12-31 or 31/12/2026, a day of this month, +7, -3 or tomorrow";
        sections = vec![ui::empty("Grid.EmptyView", "No such date", hint, &[])];
    }
    let props = json!({
        "columns": 7, "inset": "small", "searchBarPlaceholder": "Date, day of the month, +7 or tomorrow",
        "__hasServerSearch": true, "filtering": false,
    });
    view.finish(state, &month, ui::node("Grid", props, sections))
}

fn picker(settings: &Settings, state: &mut Value) -> Value {
    let (today, day) = (now().date_naive(), chosen(state));
    let years = state["screen"] == "years";
    let mut view = ui::View::default();
    let back = view.callback("screen", "days");
    let decade = state["decade"].as_i64().map_or(day.year(), |y| y as i32).div_euclid(10) * 10;
    let moves: Vec<String> = [("Next", 1, "]"), ("Previous", -1, "[")]
        .into_iter()
        .map(|(way, step, key)| {
            let title = format!("{way} {}", if years { "Ten Years" } else { "Year" });
            kit::keyed(&mut view, &title, if years { "decade" } else { "year" }, step, &[MAIN, key])
        })
        .collect();
    let (title, tiles) = if years {
        let tiles = (decade - 1..=decade + 10)
            .filter(|year| YEARS.contains(year))
            .map(|year| {
                let look = match year {
                    _ if year == day.year() => Look::Chosen,
                    _ if year == today.year() => Look::Today,
                    _ if !(decade..decade + 10).contains(&year) => Look::Faint,
                    _ => Look::Plain,
                };
                let mut ids = vec![view.action("Choose Year", "pick-year", year)];
                ids.extend(moves.iter().cloned());
                grid_item(&year.to_string(), &year.to_string(), "", tile(&year.to_string(), look), ids)
            })
            .collect();
        (format!("{decade} – {}", decade + 9), tiles)
    } else {
        let tiles = (1..=12)
            .filter_map(|month| {
                let date = NaiveDate::from_ymd_opt(day.year(), month, 1)?;
                let look = match month {
                    _ if month == day.month() => Look::Chosen,
                    _ if (date.year(), month) == (today.year(), today.month()) => Look::Today,
                    _ => Look::Plain,
                };
                let mut ids = vec![view.action("Choose Month", "pick-month", month)];
                ids.extend(moves.iter().cloned());
                Some(grid_item(&month.to_string(), &settings.write(settings.language.month_label, date), "", tile(&month.to_string(), look), ids))
            })
            .collect();
        (settings.write(settings.language.year_title, day), tiles)
    };
    let section = ui::node("Grid.Section", json!({"title": title}), tiles);
    let placeholder = if years { "Find a year" } else { "Find a month" };
    let props = json!({"columns": 4, "inset": "small", "searchBarPlaceholder": placeholder, "backActionId": back});
    view.finish(state, &title, ui::node("Grid", props, vec![section]))
}

fn show(payload: &Value, state: &mut Value) -> Value {
    let settings = Settings::read(&payload["preferences"]);
    match ui::text(state, "screen") {
        "months" | "years" => picker(&settings, state),
        _ => days(&settings, state),
    }
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => {
            let now = now();
            let two = payload["preferences"]["defaultFormat"] == "2" && !ui::text(&payload["preferences"], "format2").trim().is_empty();
            *state = json!({
                "day": iso(now.date_naive()), "time": now.format("%H:%M:%S%.3f").to_string(), "format": u8::from(two), "screen": "days", "query": "",
            });
            Ok(show(payload, state))
        }
        "extension:search-text-changed" => {
            if matches!(ui::text(state, "screen"), "months" | "years") {
                return Ok(sdk::unchanged());
            }
            let query = ui::clean_line(ui::text(payload, "searchText"), 100);
            if let Some(day) = understood(&query, chosen(state), now().date_naive()) {
                state["day"] = json!(iso(day));
            }
            state["query"] = json!(query);
            Ok(show(payload, state))
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(show(payload, state)) };
            let day = chosen(state);
            let number = data.as_i64().unwrap_or_default();
            match verb.as_str() {
                "paste" | "copy" => {
                    let day = data.as_str().and_then(kit::date).unwrap_or(day);
                    let text = output(&Settings::read(&payload["preferences"]), state, day)?;
                    if verb == "paste" {
                        return kit::paste(ctx, &text).await;
                    }
                    return ui::copy_text(ctx, &text, "Copied to clipboard").await;
                }
                "reference" => return ui::open_url(ctx, FORMATS).await,
                "settings" => return kit::settings(ctx).await,
                "format" => state["format"] = data,
                "screen" => {
                    state["screen"] = data;
                    state["decade"] = Value::Null;
                }
                "today" => state["day"] = json!(iso(now().date_naive())),
                "choose" => state["day"] = data,
                "move" => state["day"] = json!(iso(shift(day, number)?)),
                "year" => state["day"] = json!(iso(shift(day, number * 12)?)),
                "decade" => {
                    let from = state["decade"].as_i64().unwrap_or(day.year().into());
                    state["decade"] = json!((from + number * 10).clamp(1000, 9999));
                }
                "pick-year" => {
                    state["day"] = json!(iso(shift(day, (number - i64::from(day.year())) * 12)?));
                    state["screen"] = json!("months");
                }
                "pick-month" => {
                    state["day"] = json!(iso(shift(day, number - i64::from(day.month()))?));
                    state["screen"] = json!("days");
                }
                _ => {}
            }
            // The typed text has been used; a newly typed one starts from here.
            state["query"] = json!("");
            Ok(show(payload, state))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        kit::date(text).unwrap()
    }

    #[test]
    fn the_search_box_understands_dates() {
        let (shown, today) = (day("2026-02-10"), day("2026-12-24"));
        for (text, expected) in [
            ("2026-12-31", "2026-12-31"), ("31/12/2026", "2026-12-31"), ("28", "2026-02-28"), ("5", "2026-02-05"), ("+7", "2026-12-31"),
            ("- 24", "2026-11-30"), ("Tomorrow", "2026-12-25"), ("yesterday", "2026-12-23"),
        ] {
            assert_eq!(understood(text, shown, today), Some(day(expected)), "{text}");
        }
        for text in ["", "30", "0", "+", "+99999999999999999999", "+4000000", "завтра", "🙂", "31/02/2026", "0999-01-01", "--5"] {
            assert_eq!(understood(text, shown, today), None, "{text}");
        }
    }

    #[test]
    fn months_keep_the_day_when_they_can() {
        assert_eq!(shift(day("2026-01-31"), 1), Ok(day("2026-02-28")));
        assert_eq!(shift(day("2024-02-29"), -12), Ok(day("2023-02-28")));
        assert!(shift(day("9999-12-01"), 1).is_err() && shift(day("1000-01-01"), -1).is_err() && shift(day("2026-01-01"), i64::MIN).is_err());
    }

    #[test]
    fn settings_have_defaults() {
        let settings = Settings::read(&json!({"format1": " ", "format2": "d", "weekNumbers": "auto"}));
        assert_eq!((settings.formats, settings.weeks), (vec!["yyyy-MM-dd".to_owned(), "d".to_owned()], Some((0, 1))));
        assert_eq!(Settings::read(&json!({"weekStart": "1", "weekNumbers": "auto"})).weeks, Some((1, 4)));
        assert_eq!(Settings::read(&Value::Null).weeks, None);
    }
}
