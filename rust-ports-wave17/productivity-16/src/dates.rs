//! Finds days that are written in English, such as "next friday at 5pm" or "May 4". Days without a
//! year or week lie ahead, as with the option `forwardDate` of the library the original uses.
use chrono::{Datelike, Days, Local, Months, NaiveDate, NaiveDateTime, Timelike};
use regex::{Captures, Regex};
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The place in the text, in bytes.
    pub start: usize,
    pub end: usize,
    pub day: NaiveDate,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Day,
    Weekday,
    Time,
    /// "morning" and the like count only beside a day.
    Part,
}

type Read = fn(&Captures, NaiveDateTime) -> Option<(Kind, NaiveDate)>;

const WEEKDAYS: &str = "sunday|sun|monday|mon|tuesday|tues|tue|wednesday|wed|thursday|thurs|thur|thu|friday|fri|saturday|sat";
const MONTHS: &str = "january|jan|february|feb|march|mar|april|apr|may|june|jun|july|jul|august|aug|september|sept|sep|october|oct|november|nov|december|dec";
const NUMBERS: [&str; 13] = ["", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
const NUMBER: &str = r"\d{1,3}|an?|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve";
const UNIT: &str = "minutes?|mins?|hours?|hrs?|days?|weeks?|months?|years?";

/// The patterns. Where a pattern has a group `span`, only that part is the date.
fn rules() -> &'static [(Regex, Read)] {
    static RULES: OnceLock<Vec<(Regex, Read)>> = OnceLock::new();
    RULES.get_or_init(|| {
        let table: [(String, Read); 13] = [
            (r"\b(\d{4})-(\d{1,2})-(\d{1,2})(?:T\d{1,2}:\d{2}(?::\d{2})?)?\b".into(), |c, _| explicit(number(c, 1)?, number(c, 2)?, number(c, 3)?)),
            (r"\b(\d{1,2})/(\d{1,2})(?:/(\d{4}|\d{2}))?\b".into(), |c, now| dated(year(c, 3), number(c, 1)?, number(c, 2)?, now)),
            (format!(r"\b({MONTHS})\.?\s+(\d{{1,2}})(?:st|nd|rd|th)?(?:,?\s+(\d{{4}}))?\b"), |c, now| dated(year(c, 3), month(c.get(1)?.as_str())?, number(c, 2)?, now)),
            (format!(r"\b(\d{{1,2}})(?:st|nd|rd|th)?\s+(?:of\s+)?({MONTHS})\b(?:\.?,?\s+(\d{{4}})\b)?"), |c, now| dated(year(c, 3), month(c.get(2)?.as_str())?, number(c, 1)?, now)),
            (format!(r"\b({MONTHS})\.?\s+(\d{{4}})\b"), |c, _| explicit(number(c, 2)?, month(c.get(1)?.as_str())?, 1)),
            (format!(r"\b(?:(this|last|past|next)\s+)?({WEEKDAYS})\b(?:\s+(this|last|past|next)\s+week\b)?"), weekday),
            (r"\b(today|tonight|now|tomorrow|tmrw?|yesterday)\b".into(), |c, now| {
                let shift = match c.get(1)?.as_str().to_lowercase().as_str() {
                    "today" | "tonight" | "now" => 0,
                    "yesterday" => -1,
                    _ => 1,
                };
                Some((Kind::Day, moved(now, shift, "day")?))
            }),
            (r"\bthis\s+(?:morning|afternoon|evening|night)\b".into(), |_, now| Some((Kind::Day, now.date()))),
            (r"\b(?:morning|afternoon|evening|night)\b".into(), |_, now| Some((Kind::Part, now.date()))),
            (r"\bnext\s+(week|month|year)\b".into(), |c, now| Some((Kind::Day, moved(now, 1, c.get(1)?.as_str())?))),
            (format!(r"\b(?:in|within)\s+({NUMBER})\s+({UNIT})\b"), |c, now| Some((Kind::Day, moved(now, amount(c.get(1)?.as_str())?, c.get(2)?.as_str())?))),
            (format!(r"\b({NUMBER})\s+({UNIT})\s+(ago|later|from\s+now|from\s+today)\b"), |c, now| {
                let count = amount(c.get(1)?.as_str())?;
                let back = c.get(3)?.as_str().eq_ignore_ascii_case("ago");
                Some((Kind::Day, moved(now, if back { -count } else { count }, c.get(2)?.as_str())?))
            }),
            (r"\b(?P<span>(?P<hour>\d{1,2}):(?P<minute>\d{2})(?::\d{2})?(?:\s*(?P<half>[ap])m\b)?|(?P<hour2>\d{1,2})\s*(?P<half2>[ap])m\b|(?P<word>noon|midday|midnight)\b)|\bat\s+(?P<bare>\d{1,2})\b".into(), time),
        ];
        // The patterns are fixed and a test compiles them all.
        table.into_iter().filter_map(|(pattern, read)| Some((Regex::new(&format!("(?i){pattern}")).ok()?, read))).collect()
    })
}

fn number<T: std::str::FromStr>(c: &Captures, group: usize) -> Option<T> {
    c.get(group)?.as_str().parse().ok()
}

fn year(c: &Captures, group: usize) -> Option<i32> {
    let year: i32 = number(c, group)?;
    Some(if year < 100 { 2000 + year } else { year })
}

fn month(name: &str) -> Option<u32> {
    let place = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|short| name.to_lowercase().starts_with(short))?;
    u32::try_from(place + 1).ok()
}

fn amount(word: &str) -> Option<i64> {
    let word = word.to_lowercase();
    if word == "a" || word == "an" {
        return Some(1);
    }
    word.parse().ok().or_else(|| i64::try_from(NUMBERS.iter().position(|name| *name == word)?).ok())
}

fn explicit(year: i32, month: u32, day: u32) -> Option<(Kind, NaiveDate)> {
    Some((Kind::Day, NaiveDate::from_ymd_opt(year, month, day)?))
}

/// Without a year the next such day is meant, which can be today.
fn dated(year: Option<i32>, month: u32, day: u32, now: NaiveDateTime) -> Option<(Kind, NaiveDate)> {
    if let Some(year) = year {
        return explicit(year, month, day);
    }
    // Nine years hold a 29 February in any case.
    let day = (0..9).filter_map(|years| NaiveDate::from_ymd_opt(now.year().checked_add(years)?, month, day)).find(|day| *day >= now.date())?;
    Some((Kind::Day, day))
}

fn moved(now: NaiveDateTime, count: i64, unit: &str) -> Option<NaiveDate> {
    let months = |count: i64| {
        let step = Months::new(u32::try_from(count.unsigned_abs()).ok()?);
        if count < 0 { now.date().checked_sub_months(step) } else { now.date().checked_add_months(step) }
    };
    let moment = |span: chrono::TimeDelta| Some(now.checked_add_signed(span)?.date());
    match unit.to_lowercase().trim_end_matches('s') {
        "minute" | "min" => moment(chrono::TimeDelta::try_minutes(count)?),
        "hour" | "hr" => moment(chrono::TimeDelta::try_hours(count)?),
        "day" => moment(chrono::TimeDelta::try_days(count)?),
        "week" => moment(chrono::TimeDelta::try_weeks(count)?),
        "month" => months(count),
        "year" => months(count.checked_mul(12)?),
        _ => None,
    }
}

fn weekday(c: &Captures, now: NaiveDateTime) -> Option<(Kind, NaiveDate)> {
    let name = c.get(2)?.as_str().to_lowercase();
    let wanted = u32::try_from(["su", "mo", "tu", "we", "th", "fr", "sa"].iter().position(|short| name.starts_with(short))?).ok()?;
    let today = now.weekday().num_days_from_sunday();
    let ahead = (wanted + 7 - today) % 7;
    let modifier = c.get(1).or(c.get(3)).map(|word| word.as_str().to_lowercase()).unwrap_or_default();
    let day = match modifier.as_str() {
        "last" | "past" => now.date().checked_sub_days(Days::new(u64::from(if ahead == 0 { 7 } else { 7 - ahead })))?,
        "next" => {
            // "next" means the week after this one; a week begins on Monday here, and from a
            // Sunday the coming days already belong to the next week.
            let days = match today {
                0 if wanted == 0 => 7,
                0 => wanted,
                6 if wanted == 6 => 7,
                6 if wanted == 0 => 8,
                6 => 1 + wanted,
                _ if wanted < today && wanted != 0 => ahead,
                _ => ahead + 7,
            };
            now.date().checked_add_days(Days::new(u64::from(days)))?
        }
        _ => now.date().checked_add_days(Days::new(u64::from(ahead)))?,
    };
    Some((Kind::Weekday, day))
}

/// A time of day alone means today, or tomorrow when it is over.
fn time(c: &Captures, now: NaiveDateTime) -> Option<(Kind, NaiveDate)> {
    let part = |name: &str| c.name(name).map(|part| part.as_str().to_lowercase());
    let hour: Option<u32> = part("hour").or(part("hour2")).or(part("bare")).and_then(|hour| hour.parse().ok());
    let minute: u32 = part("minute").map_or(Some(0), |minute| minute.parse().ok())?;
    let hour = match (hour, part("half").or(part("half2")).as_deref(), part("word").as_deref()) {
        (_, _, Some("midnight")) => 0,
        (_, _, Some(_)) => 12,
        (Some(hour @ 1..=12), Some("p"), _) => hour % 12 + 12,
        (Some(hour @ 1..=12), Some(_), _) => hour % 12,
        (Some(hour @ 0..=23), None, _) => hour,
        _ => return None,
    };
    if minute > 59 {
        return None;
    }
    let over = hour * 60 + minute < now.hour() * 60 + now.minute();
    Some((Kind::Time, if over { now.date().succ_opt()? } else { now.date() }))
}

/// Whether the text between `start` and `end` stands alone and is no part of a path or a name.
fn alone(text: &str, start: usize, end: usize) -> bool {
    let bad = |c: Option<char>, signs: &str| c.is_some_and(|c| c.is_alphanumeric() || signs.contains(c));
    let before = text.get(..start).and_then(|text| text.chars().next_back());
    let mut after = text.get(end..).unwrap_or_default().chars();
    let next = after.next();
    // "10.5" is a number, "Friday." the end of a sentence.
    !bad(before, "/\\-_.#@&:=$€£") && !bad(next, "/\\-_@:=%") && !(next == Some('.') && bad(after.next(), ""))
}

/// The days in `text`, in their order.
pub fn find(text: &str, now: NaiveDateTime) -> Vec<Found> {
    let mut all: Vec<(Kind, Found)> = vec![];
    for (rule, read) in rules() {
        for captures in rule.captures_iter(text) {
            let Some(place) = captures.name("span").or(captures.name("bare")).or(captures.get(0)) else { continue };
            if alone(text, place.start(), place.end()) {
                all.extend(read(&captures, now).map(|(kind, day)| (kind, Found { start: place.start(), end: place.end(), day })));
            }
        }
    }
    all.sort_by_key(|(_, found)| (found.start, std::cmp::Reverse(found.end)));
    let mut merged: Vec<(Kind, Found)> = vec![];
    for (kind, found) in all {
        let Some((last_kind, last)) = merged.last_mut() else {
            merged.push((kind, found));
            continue;
        };
        if found.start < last.end {
            continue;
        }
        let between = text.get(last.end..found.start).unwrap_or("?").trim().to_lowercase();
        let near = matches!(between.as_str(), "" | "," | "at" | "on");
        let day = match (*last_kind, kind) {
            _ if !near => None,
            (Kind::Day | Kind::Weekday, Kind::Time | Kind::Part) => Some(last.day),
            (Kind::Time, Kind::Day | Kind::Weekday) | (Kind::Weekday, Kind::Day) => Some(found.day),
            _ => None,
        };
        match day {
            Some(day) => {
                *last = Found { start: last.start, end: found.end, day };
                *last_kind = Kind::Day;
            }
            None => merged.push((kind, found)),
        }
    }
    merged.into_iter().filter(|(kind, _)| *kind != Kind::Part).map(|(_, found)| found).collect()
}

/// A day typed into a date field: `2027-01-31`, also with a time behind it, or words such as "tomorrow".
pub fn day(raw: &str, now: NaiveDateTime) -> Option<NaiveDate> {
    let raw = raw.trim();
    let iso = raw.get(..10).filter(|_| raw.len() == 10 || raw[10..].starts_with(['T', ' '])).and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok());
    iso.or_else(|| match find(raw, now).as_slice() {
        [found] if found.start == 0 && found.end == raw.len() => Some(found.day),
        _ => None,
    })
}

pub fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Wednesday, a little after noon.
    fn at(day: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("{day}T12:30:00"), "%Y-%m-%dT%H:%M:%S").unwrap()
    }

    fn wednesday() -> NaiveDateTime {
        at("2026-03-04")
    }

    fn one(text: &str) -> String {
        let found = find(text, wednesday());
        found.iter().map(|found| format!("{}={}", &text[found.start..found.end], found.day)).collect::<Vec<_>>().join(" + ")
    }

    #[test]
    fn every_pattern_compiles() {
        assert_eq!(rules().len(), 13);
    }

    #[test]
    fn days_are_found_with_their_place() {
        for (text, wanted) in [
            ("Follow up tomorrow morning now-ish", "tomorrow morning=2026-03-05"),
            ("Expenses by Friday", "Friday=2026-03-06"),
            ("wed", "wed=2026-03-04"),
            ("call mon at 9am", "mon at 9am=2026-03-09"),
            ("next friday", "next friday=2026-03-13"),
            ("next mon", "next mon=2026-03-09"),
            ("last wed", "last wed=2026-02-25"),
            ("friday next week", "friday next week=2026-03-13"),
            ("Review on May 4", "May 4=2026-05-04"),
            ("May 4th, 2025!", "May 4th, 2025=2025-05-04"),
            ("the 4th of march", "4th of march=2026-03-04"),
            ("3 Mar", "3 Mar=2027-03-03"),
            ("Feb 29", "Feb 29=2028-02-29"),
            ("Dec 2026", "Dec 2026=2026-12-01"),
            ("Friday, May 8", "Friday, May 8=2026-05-08"),
            ("in 3 days", "in 3 days=2026-03-07"),
            ("in two weeks", "in two weeks=2026-03-18"),
            ("a month from now", "a month from now=2026-04-04"),
            ("2 days ago", "2 days ago=2026-03-02"),
            ("in 13 hours", "in 13 hours=2026-03-05"),
            ("next month", "next month=2026-04-04"),
            ("2026-12-31T10:00 party", "2026-12-31T10:00=2026-12-31"),
            ("pay 5/4", "5/4=2026-05-04"),
            ("pay 5/4/27", "5/4/27=2027-05-04"),
            ("5pm tomorrow", "5pm tomorrow=2026-03-05"),
            ("gym 17:30", "17:30=2026-03-04"),
            ("gym at 9", "9=2026-03-05"),
            ("at noon", "noon=2026-03-05"),
            ("this evening", "this evening=2026-03-04"),
            ("today and tomorrow", "today=2026-03-04 + tomorrow=2026-03-05"),
            ("завтра tomorrow 🙂", "tomorrow=2026-03-05"),
        ] {
            assert_eq!(one(text), wanted, "{text}");
        }
    }

    #[test]
    fn other_words_are_left_alone() {
        for text in ["", "Buy morning coffee", "sun-dried tomatoes", "version 1.2.3", "a/5/4/b", "13/45", "Feb 31", "99:99", "10.5pm.", "monday.com board", "#today", "You may call", "25:00", "in 0x3 days", "сегодня 🙂", "in 999 centuries"] {
            assert_eq!(one(text), "", "{text}");
        }
    }

    #[test]
    fn next_from_a_weekend() {
        let next = |today: &str, name: &str| find(&format!("next {name}"), at(today)).first().map(|found| found.day.to_string()).unwrap_or_default();
        assert_eq!([next("2026-03-07", "sat"), next("2026-03-07", "sun"), next("2026-03-07", "mon")], ["2026-03-14", "2026-03-15", "2026-03-09"]);
        assert_eq!([next("2026-03-08", "sun"), next("2026-03-08", "mon")], ["2026-03-15", "2026-03-09"]);
    }

    #[test]
    fn a_field_takes_a_day_and_nothing_else() {
        let read = |raw: &str| day(raw, wednesday()).map(|day| day.to_string()).unwrap_or_default();
        assert_eq!([read("2027-01-31"), read("2027-01-31T10:00:00Z"), read(" tomorrow "), read("fri")], ["2027-01-31", "2027-01-31", "2026-03-05", "2026-03-06"]);
        for bad in ["", "2027-02-31", "call tomorrow", "31.01.2027", "завтра-завтра", "2027-01-311"] {
            assert_eq!(read(bad), "", "{bad}");
        }
    }
}
