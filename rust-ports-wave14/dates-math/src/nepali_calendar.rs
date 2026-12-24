//! Nepali Calendar: Bikram Sambat months from 2000 to 2090.
//!
//! A Bikram Sambat month begins when the sun enters the next sign, so its first days follow the
//! length of the sidereal year. The model below gives the published calendar for every month from
//! 2000 to 2083. The published forecast differs from it by one day in some later months; those
//! months are listed.
use crate::kit::{self, MAIN};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const FIRST_YEAR: i64 = 2000;
const LAST_YEAR: i64 = 2090;
/// Days in a sidereal year, and the time of each month's beginning in 2000 BS.
const YEAR: f64 = 365.25883;
const BEGINNINGS: [f64; 12] =
    [0.012, 30.935, 62.37, 93.782, 125.488, 156.511, 186.959, 216.853, 246.335, 275.947, 305.088, 334.911];
/// Year, months (from 0) that begin a day earlier, months that begin a day later.
const FORECAST: [(i64, &[usize], &[usize]); 7] = [
    (2084, &[2, 4, 5, 6, 7, 8, 9], &[]),
    (2085, &[0, 5], &[11]),
    (2086, &[1, 3, 6, 7, 9], &[]),
    (2087, &[4, 5], &[8, 10, 11]),
    (2088, &[2, 5], &[0, 10, 11]),
    (2089, &[], &[11]),
    (2090, &[1, 3, 6, 7, 9], &[]),
];

/// Months since Baisakh 2000. The month after the last one is allowed, as an end.
fn beginning(month: i64) -> i64 {
    let (year, month) = (month.div_euclid(12), month.rem_euclid(12) as usize);
    let day = (BEGINNINGS[month] + year as f64 * YEAR).floor() as i64;
    let shift = FORECAST.iter().find(|(y, _, _)| *y == FIRST_YEAR + year).map_or(0, |(_, early, late)| {
        i64::from(late.contains(&month)) - i64::from(early.contains(&month))
    });
    day + shift
}

const MONTHS: i64 = (LAST_YEAR - FIRST_YEAR + 1) * 12;

fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1943, 4, 14).unwrap_or_default()
}

fn first_day(month: i64) -> NaiveDate {
    epoch() + Duration::days(beginning(month))
}

/// The month number and the day of the month.
fn from_gregorian(date: NaiveDate) -> Option<(i64, i64)> {
    let day = (date - epoch()).num_days();
    if day < 0 || day >= beginning(MONTHS) {
        return None;
    }
    let guess = (day as f64 / YEAR * 12.) as i64;
    let month = (guess - 2..=guess + 2).rev().find(|m| *m >= 0 && beginning(*m) <= day)?;
    Some((month, day - beginning(month) + 1))
}

/// Tests may move today, so that they do not depend on the season.
fn today() -> NaiveDate {
    #[cfg(feature = "fixture-network")]
    if let Some(day) = std::env::var("TEZBAR_W14_TODAY").ok().and_then(|day| kit::date(&day)) {
        return day;
    }
    // Nepal is 5 hours 45 minutes ahead of UTC all year.
    (Utc::now() + Duration::minutes(345)).date_naive()
}

struct Words {
    months: [&'static str; 12],
    short: [&'static str; 7],
    long: [&'static str; 7],
    today: &'static str,
    copy: &'static str,
    earlier_month: &'static str,
    later_month: &'static str,
    earlier_year: &'static str,
    later_year: &'static str,
    settings: &'static str,
    already: &'static str,
}

static ENGLISH: Words = Words {
    months: ["Baisakh", "Jestha", "Ashadh", "Shrawan", "Bhadra", "Ashwin", "Kartik", "Mangsir", "Poush", "Magh", "Falgun", "Chaitra"],
    short: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    long: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"],
    today: "Go to Today",
    copy: "Copy Today's Date",
    earlier_month: "Previous Month",
    later_month: "Next Month",
    earlier_year: "Previous Year",
    later_year: "Next Year",
    settings: "Open Settings",
    already: "This month is already shown",
};

static NEPALI: Words = Words {
    months: ["बैशाख", "जेठ", "असार", "श्रावण", "भदौ", "आश्विन", "कार्तिक", "मंसिर", "पौष", "माघ", "फाल्गुन", "चैत्र"],
    short: ["आइत", "सोम", "मंगल", "बुध", "बिहि", "शुक्र", "शनि"],
    long: ["आइतबार", "सोमबार", "मंगलबार", "बुधबार", "बिहिबार", "शुक्रबार", "शनिबार"],
    today: "आज",
    copy: "आजको मिति कपी",
    earlier_month: "अघिल्लो महिना",
    later_month: "अर्को महिना",
    earlier_year: "अघिल्लो वर्ष",
    later_year: "अर्को वर्ष",
    settings: "सेटिङ",
    already: "यही महिना देखाइएको छ",
};

fn digits(number: i64, nepali: bool) -> String {
    let plain = number.to_string();
    if !nepali {
        return plain;
    }
    plain.chars().map(|c| c.to_digit(10).and_then(|d| char::from_u32(0x966 + d)).unwrap_or(c)).collect()
}

fn page(month: i64, today: Option<(i64, i64)>, monday: bool, nepali: bool) -> String {
    let words = if nepali { &NEPALI } else { &ENGLISH };
    let start = first_day(month);
    let length = beginning(month + 1) - beginning(month);
    let shift = usize::from(monday);
    let heads: Vec<&str> = (0..7).map(|i| words.short[(i + shift) % 7]).collect();
    let blank = (start.weekday().num_days_from_sunday() as usize + 7 - shift) % 7;
    let mut cells = vec![String::new(); blank];
    for day in 1..=length {
        let shown = digits(day, nepali);
        cells.push(if today == Some((month, day)) { format!("**🔸 {shown}**") } else { shown });
    }
    cells.resize(cells.len().div_ceil(7) * 7, String::new());
    let mut out = format!(
        "# {} {}\n\n{} – {}\n\n| {} |\n|{}\n",
        words.months[month.rem_euclid(12) as usize],
        digits(FIRST_YEAR + month.div_euclid(12), nepali),
        start.format("%-d %B %Y"),
        (start + Duration::days(length - 1)).format("%-d %B %Y"),
        heads.join(" | "),
        " :---: |".repeat(7),
    );
    for week in cells.chunks(7) {
        out.push_str(&format!("| {} |\n", week.join(" | ")));
    }
    out
}

fn full_date((month, day): (i64, i64), date: NaiveDate, nepali: bool) -> String {
    let words = if nepali { &NEPALI } else { &ENGLISH };
    format!(
        "{} {} {}, {}",
        digits(day, nepali),
        words.months[month.rem_euclid(12) as usize],
        digits(FIRST_YEAR + month.div_euclid(12), nepali),
        words.long[date.weekday().num_days_from_sunday() as usize],
    )
}

fn show(payload: &Value, state: &mut Value) -> Value {
    let preferences = &payload["preferences"];
    let nepali = preferences["language"] == "np";
    let words = if nepali { &NEPALI } else { &ENGLISH };
    let date = today();
    let current = from_gregorian(date);
    let month = state["month"].as_i64().or(current.map(|c| c.0)).unwrap_or(0).clamp(0, MONTHS - 1);
    state["month"] = json!(month);
    let mut view = ui::View::default();
    let mut ids = vec![kit::keyed(&mut view, words.today, "today", words.already, &["t"])];
    let title = match current {
        Some(current) => {
            let text = full_date(current, date, nepali);
            ids.push(kit::keyed(&mut view, words.copy, "copy", text.as_str(), &[MAIN, "shift", "c"]));
            text
        }
        None => "Nepali Calendar".into(),
    };
    for (title, step, keys) in [
        (words.later_month, 1, &["n"][..]),
        (words.earlier_month, -1, &["p"]),
        (words.later_year, 12, &["shift", "n"]),
        (words.earlier_year, -12, &["shift", "p"]),
    ] {
        ids.push(kit::keyed(&mut view, title, "move", step, keys));
    }
    ids.push(view.action(words.settings, "settings", Value::Null));
    let markdown = page(month, current, preferences["weekStart"] == "1", nepali);
    view.finish(state, &title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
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
            *state = json!({});
            Ok(show(payload, state))
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => {
                ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied to clipboard").await
            }
            Some((verb, _)) if verb == "settings" => kit::settings(ctx).await,
            Some((verb, note)) if verb == "today" => {
                let current = from_gregorian(today()).map(|c| c.0);
                if state["month"].as_i64() == current {
                    return Ok(ui::toast(note.as_str().unwrap_or_default(), "", true));
                }
                state["month"] = json!(current);
                Ok(show(payload, state))
            }
            Some((verb, step)) if verb == "move" => {
                let month = state["month"].as_i64().unwrap_or(0) + step.as_i64().unwrap_or(0);
                if !(0..MONTHS).contains(&month) {
                    return Err(format!("This calendar covers the years {FIRST_YEAR} to {LAST_YEAR} BS"));
                }
                state["month"] = json!(month);
                Ok(show(payload, state))
            }
            _ => Ok(show(payload, state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nepali(y: i32, m: u32, d: u32) -> Option<(i64, i64, i64)> {
        from_gregorian(NaiveDate::from_ymd_opt(y, m, d).unwrap()).map(|(month, day)| (FIRST_YEAR + month / 12, month % 12 + 1, day))
    }

    #[test]
    fn known_dates_are_converted() {
        assert_eq!(nepali(1943, 4, 14), Some((2000, 1, 1)));
        assert_eq!(nepali(2023, 4, 14), Some((2080, 1, 1)));
        assert_eq!(nepali(2024, 4, 13), Some((2081, 1, 1)));
        assert_eq!(nepali(2025, 4, 14), Some((2082, 1, 1)));
        // The 2015 earthquake: 12 Baisakh 2072. The constitution: 3 Ashwin 2072.
        assert_eq!(nepali(2015, 4, 25), Some((2072, 1, 12)));
        assert_eq!(nepali(2015, 9, 20), Some((2072, 6, 3)));
        assert_eq!((nepali(1943, 4, 13), nepali(2034, 4, 13).is_some(), nepali(2034, 4, 14)), (None, true, None));
    }

    #[test]
    fn the_calendar_has_no_gaps() {
        // The published tables for 2000 to 2090 have this many days.
        assert_eq!(beginning(MONTHS), 33_238);
        for month in 0..MONTHS {
            let length = beginning(month + 1) - beginning(month);
            assert!((29..=32).contains(&length), "{month}: {length}");
            assert_eq!(from_gregorian(first_day(month)), Some((month, 1)));
            assert_eq!(from_gregorian(first_day(month + 1) - Duration::days(1)), Some((month, length)));
        }
        let year = |y: i64| (0..12).map(|m| beginning((y - 2000) * 12 + m + 1) - beginning((y - 2000) * 12 + m)).collect::<Vec<_>>();
        assert_eq!(year(2081), [31, 32, 31, 32, 31, 30, 30, 30, 29, 30, 29, 31]);
        assert_eq!(year(2000), [30, 32, 31, 32, 31, 30, 30, 30, 29, 30, 29, 31]);
    }

    #[test]
    fn pages_follow_the_settings() {
        // 1 Baisakh 2082 was a Monday.
        let month = 82 * 12;
        let text = page(month, Some((month, 5)), true, false);
        assert!(text.contains("# Baisakh 2082") && text.contains("| Mon | Tue") && text.contains("| 1 | 2 | 3 |") && text.contains("**🔸 5**"), "{text}");
        assert!(text.contains("14 April 2025 – 14 May 2025"), "{text}");
        let text = page(month, None, false, true);
        assert!(text.contains("# बैशाख २०८२") && text.contains("| आइत |") && text.contains("|  | १ | २ |") && !text.contains("🔸"), "{text}");
        assert!(text.lines().skip(6).all(|line| line.matches('|').count() == 8), "{text}");
    }
}
