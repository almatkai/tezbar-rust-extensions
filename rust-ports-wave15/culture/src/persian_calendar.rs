//! The Persian (Jalali) calendar, computed offline. Today is the date in Iran.
use crate::shared::{common, Page, ACT, RUN};
use chrono::{DateTime, Datelike, Days, NaiveDate, TimeDelta, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const MONTHS: [&str; 12] =
    ["فروردین", "اردیبهشت", "خرداد", "تیر", "مرداد", "شهریور", "مهر", "آبان", "آذر", "دی", "بهمن", "اسفند"];
/// The week starts on Saturday.
const WEEKDAYS: [&str; 7] = ["شنبه", "یکشنبه", "دوشنبه", "سه‌شنبه", "چهارشنبه", "پنجشنبه", "جمعه"];
const LETTERS: [&str; 7] = ["ش", "ی", "د", "س", "چ", "پ", "ج"];
/// The years the calendar can show. The table of leap years below ends a little later.
const YEARS: std::ops::RangeInclusive<i32> = 1..=3000;
/// Years in which the 33-year pattern of leap years starts anew (Borkowski).
const BREAKS: [i32; 20] =
    [-61, 9, 38, 199, 426, 686, 756, 818, 1111, 1181, 1210, 1635, 2060, 2097, 2192, 2262, 2324, 2394, 2456, 3178];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Jalali {
    year: i32,
    month: u32,
    day: u32,
}

/// The first day of a year, and whether that year is a leap year.
fn new_year(year: i32) -> Option<(NaiveDate, bool)> {
    let next = BREAKS.iter().position(|start| year < *start).filter(|at| *at > 0)?;
    let mut leaps = -14;
    for pair in BREAKS[..next].windows(2) {
        let length = pair[1] - pair[0];
        leaps += length / 33 * 8 + length % 33 / 4;
    }
    let length = BREAKS[next] - BREAKS[next - 1];
    let mut passed = year - BREAKS[next - 1];
    leaps += passed / 33 * 8 + (passed % 33 + 3) / 4;
    if length % 33 == 4 && length - passed == 4 {
        leaps += 1;
    }
    let gregorian = year + 621;
    let gregorian_leaps = gregorian / 4 - (gregorian / 100 + 1) * 3 / 4 - 150;
    let march = u32::try_from(20 + leaps - gregorian_leaps).ok()?;
    if length - passed < 6 {
        passed += (length + 4) / 33 * 33 - length;
    }
    let leap = ((passed + 1) % 33 - 1) % 4 == 0;
    Some((NaiveDate::from_ymd_opt(gregorian, 3, march)?, leap))
}

impl Jalali {
    fn from_gregorian(date: NaiveDate) -> Option<Self> {
        let guess = date.year() - 621;
        let (year, start) = match new_year(guess)?.0 {
            start if start <= date => (guess, start),
            _ => (guess - 1, new_year(guess - 1)?.0),
        };
        let passed = u32::try_from((date - start).num_days()).ok()?;
        let (month, day) = match passed {
            0..=185 => (passed / 31, passed % 31),
            _ => (6 + (passed - 186) / 30, (passed - 186) % 30),
        };
        Some(Self { year, month: month + 1, day: day + 1 })
    }

    fn to_gregorian(self) -> Option<NaiveDate> {
        let before = (self.month.checked_sub(1)?) * 31 - self.month.saturating_sub(7);
        new_year(self.year)?.0.checked_add_days(Days::new(u64::from(before + self.day.checked_sub(1)?)))
    }

    fn text(self) -> String {
        persian(&format!("{:04}/{:02}/{:02}", self.year, self.month, self.day))
    }

    /// "دوشنبه، ۱ فروردین ۱۴۰۴"
    fn long(self, date: NaiveDate) -> String {
        persian(&format!("{}، {} {} {}", WEEKDAYS[weekday(date)], self.day, month_name(self.month), self.year))
    }
}

fn month_name(month: u32) -> &'static str {
    MONTHS[(month.clamp(1, 12) - 1) as usize]
}

fn month_length(year: i32, month: u32) -> u32 {
    match month {
        1..=6 => 31,
        7..=11 => 30,
        _ if new_year(year).is_some_and(|(_, leap)| leap) => 30,
        _ => 29,
    }
}

fn weekday(date: NaiveDate) -> usize {
    ((date.weekday().num_days_from_sunday() + 1) % 7) as usize
}

fn persian(text: &str) -> String {
    let digit = |c: char| c.to_digit(10).and_then(|d| char::from_u32(0x6F0 + d)).unwrap_or(c);
    text.chars().map(digit).collect()
}

/// Iran has had no summer time since 2022: it is always three and a half hours ahead of UTC.
fn iran(now: DateTime<Utc>) -> NaiveDate {
    (now + TimeDelta::minutes(210)).date_naive()
}

fn today() -> Result<(Jalali, NaiveDate), String> {
    let date = iran(Utc::now());
    let known = "The clock of this computer shows a date outside the calendar";
    Ok((Jalali::from_gregorian(date).ok_or(known)?, date))
}

/// The month `offset` months after the one of `today`.
fn month_at(today: Jalali, offset: i64) -> (i32, u32) {
    let first = i64::from(*YEARS.start()) * 12;
    let last = i64::from(*YEARS.end()) * 12 + 11;
    let months = (i64::from(today.year) * 12 + i64::from(today.month) - 1).saturating_add(offset).clamp(first, last);
    ((months / 12) as i32, (months % 12) as u32 + 1)
}

fn cell(id: String, content: &str, title: &str, subtitle: &str, ids: Vec<String>) -> Value {
    json!({"id": id, "content": content, "title": title, "subtitle": subtitle, "actionIds": ids})
}

fn calendar(state: &mut Value) -> CoreResult {
    let (today, _) = today()?;
    let offset = state["offset"].as_i64().unwrap_or_default();
    let (year, month) = month_at(today, offset);
    let mut view = ui::View::default();
    let next = view.action("Next Month", "month", offset.saturating_add(1));
    let previous = view.action("Previous Month", "month", offset.saturating_sub(1));
    let back = view.action("Go to Today", "month", 0);
    let navigation = vec![back.clone(), previous.clone(), next.clone()];
    let mut cells = vec![];
    for (index, letter) in LETTERS.iter().enumerate() {
        cells.push(cell(format!("weekday-{index}"), "🗓️", letter, WEEKDAYS[index], navigation.clone()));
    }
    for day in 1..=month_length(year, month) {
        let jalali = Jalali { year, month, day };
        let date = jalali.to_gregorian().ok_or("That month is outside the calendar")?;
        if day == 1 {
            cells.extend(
                (0..weekday(date)).map(|index| cell(format!("empty-{index}"), "▫️", " ", "", navigation.clone())),
            );
        }
        let (jalali_text, gregorian_text) = (jalali.text(), date.to_string());
        let content = match (jalali == today, weekday(date)) {
            (true, _) => "🟢",
            (false, 6) => "🟠",
            _ => "🔹",
        };
        let ids = vec![
            view.action("View Date Details", "day", json!([year, month, day])),
            view.action("Copy Jalali Date", "copy", jalali_text.as_str()),
            view.action("Copy Gregorian Date", "copy", gregorian_text.as_str()),
            next.clone(),
            previous.clone(),
            back.clone(),
        ];
        let short = persian(&format!("{}/{}", date.month(), date.day()));
        let mut props = cell(format!("{year}-{month}-{day}"), content, &persian(&day.to_string()), &short, ids);
        props["keywords"] = json!([day.to_string(), jalali_text, gregorian_text, month_name(month)]);
        cells.push(props);
    }
    let title = format!("{} {}", month_name(month), persian(&year.to_string()));
    let cells = cells.into_iter().map(|props| ui::node("Grid.Item", props, vec![])).collect();
    let heading = json!({"title": title, "subtitle": "Today is the date in Iran. Fridays are orange."});
    let props = json!({
        "columns": 7,
        "inset": "small",
        "searchBarPlaceholder": "Find a day in this month",
    });
    let root = ui::node("Grid", props, vec![ui::node("Grid.Section", heading, cells)]);
    Ok(view.finish(state, "Persian Calendar", root))
}

fn details(state: &mut Value) -> CoreResult {
    let number = |index: usize| state["day"][index].as_u64().and_then(|n| u32::try_from(n).ok());
    let wanted = || Some(Jalali { year: number(0)? as i32, month: number(1)?, day: number(2)? });
    let jalali = wanted().ok_or("That day is no longer available")?;
    let date = jalali.to_gregorian().ok_or("That day is outside the calendar")?;
    let (jalali_text, gregorian_text) = (jalali.text(), date.to_string());
    let mut markdown = format!(
        "# {}\n\n**Jalali date:** {jalali_text}\n\n**Gregorian date:** {gregorian_text}, {}\n",
        jalali.long(date),
        date.format("%A, %B %-d, %Y"),
    );
    if jalali == today()?.0 {
        markdown.push_str("\n📍 Today in Iran\n");
    }
    let mut view = ui::View::default();
    let actions = vec![
        view.action("Copy Jalali Date", "copy", jalali_text),
        view.action("Copy Gregorian Date", "copy", gregorian_text),
    ];
    Ok(Page { title: "Date Details", markdown, actions, facts: vec![], back: true }.show(view, state))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "today-date" {
        if op != RUN {
            return Ok(sdk::unchanged());
        }
        let (jalali, date) = today()?;
        return Ok(sdk::no_view(&format!("امروز {}", jalali.long(date))));
    }
    if op == RUN {
        *state = json!({"offset": 0});
    } else if op == ACT {
        if let Some((verb, data)) = ui::route(state, payload) {
            if let Some(done) = common(ctx, &verb, &data).await {
                return done;
            }
            match verb.as_str() {
                "month" => state["offset"] = data,
                "day" => state["day"] = data,
                "back" => state["day"] = Value::Null,
                _ => {}
            }
        }
    }
    if state["day"].is_array() { details(state) } else { calendar(state) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn known_dates_convert_both_ways() {
        for (year, month, day, gregorian) in [
            (1348, 10, 11, "1970-01-01"),
            (1357, 11, 22, "1979-02-11"),
            (1378, 10, 11, "2000-01-01"),
            (1399, 12, 30, "2021-03-20"),
            (1400, 1, 1, "2021-03-21"),
            (1403, 1, 1, "2024-03-20"),
            (1403, 12, 30, "2025-03-20"),
            (1404, 1, 1, "2025-03-21"),
            (1405, 7, 1, "2026-09-23"),
        ] {
            let jalali = Jalali { year, month, day };
            assert_eq!(jalali.to_gregorian(), Some(date(gregorian)));
            assert_eq!(Jalali::from_gregorian(date(gregorian)), Some(jalali));
        }
    }

    #[test]
    fn leap_years_are_the_known_ones() {
        let leap: Vec<i32> = (1370..=1412).filter(|y| month_length(*y, 12) == 30).collect();
        assert_eq!(leap, [1370, 1375, 1379, 1383, 1387, 1391, 1395, 1399, 1403, 1408, 1412]);
    }

    /// Day after day for twelve centuries, without a gap or a repeat.
    #[test]
    fn every_day_follows_the_one_before() {
        let mut day = Jalali { year: 1000, month: 1, day: 1 };
        let mut gregorian = day.to_gregorian().unwrap();
        while day.year < 2200 {
            assert_eq!(Jalali::from_gregorian(gregorian), Some(day), "{gregorian}");
            assert_eq!(day.to_gregorian(), Some(gregorian));
            gregorian = gregorian.succ_opt().unwrap();
            day.day += 1;
            if day.day > month_length(day.year, day.month) {
                (day.day, day.month) = (1, day.month + 1);
            }
            if day.month > 12 {
                (day.month, day.year) = (1, day.year + 1);
            }
        }
    }

    #[test]
    fn today_is_the_day_in_iran() {
        let at = |text: &str| iran(text.parse().unwrap());
        assert_eq!(at("2025-03-20T20:29:59Z"), date("2025-03-20"));
        assert_eq!(at("2025-03-20T20:30:00Z"), date("2025-03-21"));
    }

    #[test]
    fn texts_use_persian_digits() {
        let day = Jalali { year: 1403, month: 1, day: 1 };
        assert_eq!(day.text(), "۱۴۰۳/۰۱/۰۱");
        assert_eq!(day.long(date("2024-03-20")), "چهارشنبه، ۱ فروردین ۱۴۰۳");
    }

    #[test]
    fn months_can_be_browsed_to_the_ends() {
        let today = Jalali { year: 1403, month: 12, day: 30 };
        assert_eq!(month_at(today, 1), (1404, 1));
        assert_eq!(month_at(today, -12), (1402, 12));
        assert_eq!(month_at(today, i64::MIN), (1, 1));
        assert_eq!(month_at(today, i64::MAX), (3000, 12));
        for offset in [i64::MIN, -17_000, 0, 19_000, i64::MAX] {
            assert!(calendar(&mut json!({"offset": offset})).is_ok(), "{offset}");
        }
    }
}
