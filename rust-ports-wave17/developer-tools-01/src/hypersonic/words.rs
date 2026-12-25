//! Finds a date in a sentence such as "Call Ann next friday at 3pm" and says where it stands.
use crate::time::{midnight, plus};
use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime};
use regex::{Captures, Regex};
use std::{ops::Range, sync::OnceLock};

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The words that name the date.
    pub range: Range<usize>,
    pub day: NaiveDate,
    /// Missing when only a day is named.
    pub clock: Option<NaiveTime>,
}

const MONTHS: &str = "jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|june?|july?|aug(?:ust)?|sept?(?:ember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?";
const DAYS: &str = "mon(?:day)?|tue(?:s(?:day)?)?|wed(?:nesday)?|thu(?:rs?(?:day)?)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?";

fn day_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    // The patterns are constant and compiled by a test.
    PATTERN.get_or_init(|| {
        let forms = [
            r"(?P<word>today|tonight|tomorrow|tmr|yesterday)".to_owned(),
            r"next\s+(?P<unit>week|month)".into(),
            format!(r"(?:on\s+)?(?:(?P<which>next|this|last)\s+)?(?P<weekday>{DAYS})"),
            r"in\s+(?P<count>\d{1,3}|an?|one|two|three|four|five|six)\s+(?P<span>minute|min|hour|day|week|month)s?".into(),
            format!(r"(?:on\s+)?(?P<month>{MONTHS})\.?\s+(?P<day>\d{{1,2}})(?:st|nd|rd|th)?(?:,?\s+(?P<year>\d{{4}}))?"),
            format!(r"(?:on\s+)?(?P<day2>\d{{1,2}})(?:st|nd|rd|th)?\s+(?:of\s+)?(?P<month2>{MONTHS})(?:,?\s+(?P<year2>\d{{4}}))?"),
            r"(?:on\s+)?(?P<iso>\d{4}-\d{2}-\d{2})".into(),
            r"(?:on\s+)?(?P<m>\d{1,2})/(?P<d>\d{1,2})(?:/(?P<y>\d{4}))?".into(),
        ];
        Regex::new(&format!(r"(?i)\b(?:{})\b", forms.join("|"))).expect("constant pattern")
    })
}

fn clock_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        let forms = [
            r"(?:at\s+)?(?P<h>\d{1,2})(?::(?P<min>\d{2}))?\s*(?P<half>am|pm)",
            r"(?:at\s+)?(?P<h2>\d{1,2}):(?P<min2>\d{2})",
            r"at\s+(?P<h3>\d{1,2})",
            r"(?:at\s+)?(?P<named>noon|midnight)",
        ];
        Regex::new(&format!(r"(?i)\b(?:{})\b", forms.join("|"))).expect("constant pattern")
    })
}

fn number(found: &Captures, name: &str) -> Option<u32> {
    found.name(name)?.as_str().parse().ok()
}

/// The place of a name in a list by its first three letters, from 0.
fn place(names: &[&str], word: &str) -> Option<u32> {
    let short = word.get(..3)?.to_lowercase();
    names.iter().position(|name| *name == short).map(|at| at as u32)
}

fn month(word: &str) -> Option<u32> {
    place(&["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"], word).map(|at| at + 1)
}

/// A date without a year is the next one that is not over.
fn dated(year: Option<u32>, month: u32, day: u32, today: NaiveDate) -> Option<NaiveDate> {
    match year {
        Some(year) => NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day).filter(|d| d.year() >= 1970),
        None => (today.year()..today.year() + 9).filter_map(|year| NaiveDate::from_ymd_opt(year, month, day)).find(|d| *d >= today),
    }
}

fn day(found: &Captures, now: NaiveDateTime) -> Option<(NaiveDate, Option<NaiveTime>)> {
    let today = now.date();
    let named = |name: &str| found.name(name).map(|m| m.as_str().to_lowercase());
    let only = |day: NaiveDate| Some((day, None));
    if let Some(word) = named("word") {
        return match word.as_str() {
            "today" => only(today),
            "tonight" => Some((today, NaiveTime::from_hms_opt(20, 0, 0))),
            "yesterday" => only(plus(today, -1)),
            _ => only(plus(today, 1)),
        };
    }
    if let Some(unit) = named("unit") {
        return if unit == "week" { only(plus(today, 7)) } else { only(today.checked_add_months(Months::new(1))?) };
    }
    if let Some(weekday) = named("weekday") {
        let wanted = i64::from(place(&["mon", "tue", "wed", "thu", "fri", "sat", "sun"], &weekday)?);
        let here = i64::from(today.weekday().num_days_from_monday());
        let ahead = (wanted - here).rem_euclid(7);
        return only(plus(today, match named("which").as_deref() {
            // The one in the week after this.
            Some("next") => wanted - here + 7,
            Some("last") => if ahead == 0 { -7 } else { ahead - 7 },
            _ => ahead,
        }));
    }
    if let Some(span) = named("span") {
        let count = named("count")?;
        let count = match count.as_str() {
            "a" | "an" | "one" => 1,
            "two" => 2,
            "three" => 3,
            "four" => 4,
            "five" => 5,
            "six" => 6,
            digits => digits.parse::<u32>().ok()?,
        };
        let later = |step: Duration| now.checked_add_signed(step).map(|then| (then.date(), Some(then.time())));
        return match span.as_str() {
            "minute" | "min" => later(Duration::minutes(count.into())),
            "hour" => later(Duration::hours(count.into())),
            "day" => only(plus(today, count.into())),
            "week" => only(plus(today, i64::from(count) * 7)),
            _ => only(today.checked_add_months(Months::new(count))?),
        };
    }
    if let Some(iso) = named("iso") {
        return only(NaiveDate::parse_from_str(&iso, "%Y-%m-%d").ok()?);
    }
    for (month_name, day_name, year_name) in [("month", "day", "year"), ("month2", "day2", "year2")] {
        if let Some(word) = named(month_name) {
            return only(dated(number(found, year_name), month(&word)?, number(found, day_name)?, today)?);
        }
    }
    // The month comes first, as in the original.
    only(dated(number(found, "y"), number(found, "m")?, number(found, "d")?, today)?)
}

fn clock(found: &Captures) -> Option<NaiveTime> {
    if let Some(name) = found.name("named") {
        return NaiveTime::from_hms_opt(if name.as_str().eq_ignore_ascii_case("noon") { 12 } else { 0 }, 0, 0);
    }
    if let Some(half) = found.name("half") {
        let hour = number(found, "h").filter(|hour| (1..=12).contains(hour))? % 12;
        let hour = if half.as_str().eq_ignore_ascii_case("pm") { hour + 12 } else { hour };
        return NaiveTime::from_hms_opt(hour, number(found, "min").unwrap_or(0), 0);
    }
    let hour = number(found, "h2").or_else(|| number(found, "h3"))?;
    NaiveTime::from_hms_opt(hour, number(found, "min2").unwrap_or(0), 0)
}

pub fn find(text: &str, now: NaiveDateTime) -> Option<Found> {
    let day = day_pattern().captures_iter(text).find_map(|found| {
        let whole = found.get(0)?;
        day(&found, now).map(|(day, clock)| Found { range: whole.range(), day, clock })
    });
    let clock = clock_pattern().captures_iter(text).find_map(|found| {
        let range = found.get(0)?.range();
        // "12/05" and "2026-05-24" are no times.
        let free = day.as_ref().is_none_or(|day| range.end <= day.range.start || range.start >= day.range.end);
        clock(&found).filter(|_| free).map(|clock| (range, clock))
    });
    match (day, clock) {
        (Some(day), Some((range, clock))) if near(text, &day.range, &range) => Some(Found { range: day.range.start.min(range.start)..day.range.end.max(range.end), day: day.day, clock: Some(clock) }),
        (Some(day), _) => Some(day),
        (None, Some((range, clock))) => Some(Found { range, day: now.date(), clock: Some(clock) }),
        _ => None,
    }
}

/// Only spaces, commas and "on" stand between the two.
fn near(text: &str, a: &Range<usize>, b: &Range<usize>) -> bool {
    let between = text.get(a.end.min(b.end)..a.start.max(b.start)).unwrap_or_default().to_lowercase();
    matches!(between.replace(',', " ").trim(), "" | "on")
}

/// A date for Notion: a plain day, or a moment with the offset of this computer.
pub fn notion(day: NaiveDate, clock: Option<NaiveTime>) -> String {
    match clock {
        None => day.format("%Y-%m-%d").to_string(),
        Some(clock) => {
            let moment = crate::time::moment(day.and_time(clock));
            moment.with_timezone(&chrono::Local).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
        }
    }
}

/// A date of Notion as the wall clock here, and whether it has a time.
pub fn wall(raw: &str) -> Option<(NaiveDateTime, bool)> {
    if let Ok(day) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some((midnight(day), false));
    }
    crate::time::parse_moment(raw).map(|moment| (crate::time::at(moment), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_found_in_sentences() {
        // A Wednesday.
        let now = NaiveDate::from_ymd_opt(2026, 6, 24).unwrap().and_hms_opt(10, 0, 0).unwrap();
        for (text, words, date) in [
            ("Позвонить Анне 😀 tomorrow", "tomorrow", "2026-06-25"),
            ("Call Ann next friday at 3pm please", "next friday at 3pm", "2026-07-03 15:00"),
            ("Ship on Friday", "on Friday", "2026-06-26"),
            ("this wed", "this wed", "2026-06-24"),
            ("last monday", "last monday", "2026-06-22"),
            ("next week plan", "next week", "2026-07-01"),
            ("Report in 3 days", "in 3 days", "2026-06-27"),
            ("Tea in an hour", "in an hour", "2026-06-24 11:00"),
            ("Party Jul 4th, 2027 at noon", "Jul 4th, 2027 at noon", "2027-07-04 12:00"),
            ("Pay 3 march", "3 march", "2027-03-03"),
            ("Meet 5:30 pm tomorrow", "5:30 pm tomorrow", "2026-06-25 17:30"),
            ("Meet at 17", "at 17", "2026-06-24 17:00"),
            ("Trip 2026-08-01 09:15", "2026-08-01 09:15", "2026-08-01 09:15"),
            ("Due 12/05", "12/05", "2026-12-05"),
            ("Leap feb 29", "feb 29", "2028-02-29"),
        ] {
            let found = find(text, now).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(&text[found.range.clone()], words, "{text}");
            let shown = found.clock.map_or(found.day.to_string(), |c| found.day.and_time(c).format("%Y-%m-%d %H:%M").to_string());
            assert_eq!(shown, date, "{text}");
        }
        for text in ["", "Buy milk", "Room 25:00", "Feb 31 of nowhere", "version 13/45", "Sunset photos", "monitor", "Марш 5"] {
            assert_eq!(find(text, now), None, "{text}");
        }
    }

    #[test]
    fn dates_go_to_notion_and_back() {
        let day = NaiveDate::from_ymd_opt(2026, 5, 24).unwrap();
        assert_eq!(notion(day, None), "2026-05-24");
        assert_eq!(wall("2026-05-24"), Some((midnight(day), false)));
        let clock = NaiveTime::from_hms_opt(9, 30, 0);
        assert_eq!(wall(&notion(day, clock)), Some((day.and_time(clock.unwrap()), true)));
        assert_eq!(wall("нет"), None);
    }
}
