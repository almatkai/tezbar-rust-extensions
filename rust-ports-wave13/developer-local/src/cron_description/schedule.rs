//! The cron parser, its plain-language description and the search for the next run.
use chrono::{DateTime, Datelike, Duration, MappedLocalTime, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
const ORDINALS: [&str; 5] = ["first", "second", "third", "fourth", "fifth"];
const LAST_YEAR: u32 = 2099;
/// Far enough for any repeating date; the rarest, a leap day, is at most eight years away.
const SEARCH_DAYS: usize = 366 * 40;

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Second,
    Minute,
    Hour,
    MonthDay,
    Month,
    WeekDay,
    Year,
}

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Unit::Second => "second",
            Unit::Minute => "minute",
            Unit::Hour => "hour",
            Unit::MonthDay => "day of month",
            Unit::Month => "month",
            Unit::WeekDay => "day of week",
            Unit::Year => "year",
        }
    }

    fn bounds(self) -> (u32, u32) {
        match self {
            Unit::Second | Unit::Minute => (0, 59),
            Unit::Hour => (0, 23),
            Unit::MonthDay => (1, 31),
            Unit::Month => (1, 12),
            // Both 0 and 7 are Sunday.
            Unit::WeekDay => (0, 7),
            Unit::Year => (1970, LAST_YEAR),
        }
    }

    fn value(self, text: &str) -> Result<u32, String> {
        let names: &[&str] = match self {
            Unit::Month => &MONTHS,
            Unit::WeekDay => &DAYS,
            _ => &[],
        };
        let first = u32::from(self == Unit::Month);
        let named = names.iter().position(|name| {
            name.eq_ignore_ascii_case(text) || name.get(..3).is_some_and(|short| short.eq_ignore_ascii_case(text))
        });
        let (low, high) = self.bounds();
        let value = match named {
            Some(index) => index as u32 + first,
            None if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => text.parse().unwrap_or(u32::MAX),
            None => return Err(format!("\"{}\" is not a valid {}.", shorten(text), self.name())),
        };
        if (low..=high).contains(&value) {
            Ok(value)
        } else {
            Err(format!("The {} must be from {low} to {high}.", self.name()))
        }
    }

    fn word(self, value: u32) -> String {
        let name = match self {
            Unit::Month => MONTHS.get(value.wrapping_sub(1) as usize),
            Unit::WeekDay => DAYS.get(value as usize % 7),
            _ => None,
        };
        name.map_or_else(|| value.to_string(), |name| (*name).to_owned())
    }
}

fn shorten(text: &str) -> String {
    text.chars().take(20).collect()
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Every(u32),
    One(u32),
    Span(u32, u32, u32),
    From(u32, u32),
    /// Days before the end of the month; zero is the last day.
    MonthEnd(u32),
    LastWorkday,
    Workday(u32),
    LastWeekDay(u32),
    Nth(u32, u32),
}

/// One field of the expression. `open` means `*` or `?`: it puts no limit on the date.
struct Field {
    unit: Unit,
    open: bool,
    parts: Vec<Part>,
}

impl Field {
    fn parse(unit: Unit, text: &str) -> Result<Self, String> {
        let days = matches!(unit, Unit::MonthDay | Unit::WeekDay);
        if text == "*" || text == "*/1" || (text == "?" && days) {
            return Ok(Self { unit, open: true, parts: vec![Part::Every(1)] });
        }
        let parts = text.split(',').map(|part| Self::part(unit, part)).collect::<Result<Vec<_>, _>>()?;
        Ok(Self { unit, open: false, parts })
    }

    fn part(unit: Unit, text: &str) -> Result<Part, String> {
        let wrong = || format!("\"{}\" is not a valid {}.", shorten(text), unit.name());
        if text.is_empty() {
            return Err(format!("A value is missing in the {} field.", unit.name()));
        }
        let upper = text.to_ascii_uppercase();
        if unit == Unit::MonthDay {
            if upper == "L" {
                return Ok(Part::MonthEnd(0));
            }
            if upper == "LW" || upper == "WL" {
                return Ok(Part::LastWorkday);
            }
            if let Some(offset) = upper.strip_prefix("L-") {
                let offset = offset.parse().ok().filter(|n| (1..=30).contains(n)).ok_or_else(wrong)?;
                return Ok(Part::MonthEnd(offset));
            }
            if let Some(day) = upper.strip_suffix('W') {
                return unit.value(day).map(Part::Workday);
            }
        }
        if unit == Unit::WeekDay {
            if let Some(day) = upper.strip_suffix('L').filter(|day| !day.is_empty()) {
                return unit.value(day).map(|day| Part::LastWeekDay(day % 7));
            }
            if let Some((day, nth)) = upper.split_once('#') {
                let nth = nth.parse().ok().filter(|n| (1..=5).contains(n)).ok_or_else(wrong)?;
                return Ok(Part::Nth(unit.value(day)? % 7, nth));
            }
        }
        let (range, step) = match text.split_once('/') {
            None => (text, None),
            Some((range, step)) => {
                let valid = step.bytes().all(|b| b.is_ascii_digit());
                let step = step.parse::<u32>().ok().filter(|n| valid && *n > 0);
                (range, Some(step.ok_or_else(|| format!("The step in \"{}\" must be a number above 0.", shorten(text)))?))
            }
        };
        if range == "*" {
            return Ok(Part::Every(step.unwrap_or(1)));
        }
        if let Some((from, to)) = range.split_once('-') {
            let (from, mut to) = (unit.value(from)?, unit.value(to)?);
            // "Fri-Sun" ends on day 0, which is also day 7.
            if unit == Unit::WeekDay && to == 0 && from > 0 {
                to = 7;
            }
            if from > to {
                return Err(format!("The range \"{}\" runs backwards.", shorten(range)));
            }
            return Ok(Part::Span(from, to, step.unwrap_or(1)));
        }
        let value = unit.value(range)?;
        Ok(match step {
            Some(step) => Part::From(value, step),
            None if unit == Unit::WeekDay => Part::One(value % 7),
            None => Part::One(value),
        })
    }

    /// Whether a plain value matches; the calendar rules (`L`, `W`, `#`) are in `Cron::on`.
    fn has(&self, value: u32) -> bool {
        let (low, high) = self.unit.bounds();
        self.parts.iter().any(|part| {
            let (from, to, step) = match *part {
                Part::Every(step) => (low, high, step),
                Part::One(one) => (one, one, 1),
                Part::Span(from, to, step) => (from, to, step),
                Part::From(from, step) => (from, high, step),
                _ => return false,
            };
            let hit = |value: u32| (from..=to).contains(&value) && (value - from).is_multiple_of(step);
            // Sunday also matches a range that ends on 7; `*/7` counts from 0 and needs no help.
            hit(value) || (self.unit == Unit::WeekDay && value == 0 && !matches!(part, Part::Every(_)) && hit(7))
        })
    }

    fn values(&self) -> Vec<u32> {
        let (low, high) = self.unit.bounds();
        let high = if self.unit == Unit::WeekDay { 6 } else { high };
        (low..=high).filter(|value| self.has(*value)).collect()
    }

    /// The values when the field is only a short list of single values.
    fn singles(&self) -> Option<Vec<u32>> {
        let single = |part: &Part| matches!(part, Part::One(_));
        self.parts.iter().all(single).then(|| self.values())
    }

    fn only_zero(&self) -> bool {
        self.singles().is_some_and(|values| values == [0])
    }
}

fn join(words: &[String], last: &str) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [start @ .., end] => format!("{} {last} {end}", start.join(", ")),
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

pub struct Cron {
    second: Field,
    minute: Field,
    hour: Field,
    month_day: Field,
    month: Field,
    week_day: Field,
    year: Field,
}

impl Cron {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Type a cron expression, for example 0 9 * * 1-5.".into());
        }
        if text.len() > 512 {
            return Err("That expression is too long.".into());
        }
        let text = match text.to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            "@minutely" => "* * * * *",
            "@secondly" => "* * * * * *",
            "@weekdays" => "0 0 * * 1-5",
            "@weekends" => "0 0 * * 0,6",
            "@reboot" => return Err("@reboot runs at startup, so it has no schedule.".into()),
            other if other.starts_with('@') => return Err(format!("\"{}\" is not a known shortcut.", shorten(other))),
            _ => text,
        };
        let mut fields: Vec<&str> = text.split_whitespace().collect();
        let year_last = fields.last().is_some_and(|last| {
            last.split([',', '-', '/']).any(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()))
        });
        match fields.len() {
            5 => {
                fields.insert(0, "0");
                fields.push("*");
            }
            6 if year_last => fields.insert(0, "0"),
            6 => fields.push("*"),
            7 => {}
            n => return Err(format!("A cron expression has 5 to 7 fields; this one has {n}.")),
        }
        let [second, minute, hour, month_day, month, week_day, year] = fields[..] else {
            return Err("A cron expression has 5 to 7 fields.".into());
        };
        Ok(Self {
            second: Field::parse(Unit::Second, second)?,
            minute: Field::parse(Unit::Minute, minute)?,
            hour: Field::parse(Unit::Hour, hour)?,
            month_day: Field::parse(Unit::MonthDay, month_day)?,
            month: Field::parse(Unit::Month, month)?,
            week_day: Field::parse(Unit::WeekDay, week_day)?,
            year: Field::parse(Unit::Year, year)?,
        })
    }

    /// Whether the schedule runs on a date. When both day fields are limited, either is enough.
    fn on(&self, date: NaiveDate) -> bool {
        if !self.month.has(date.month()) || !self.year.has(date.year().unsigned_abs()) {
            return false;
        }
        let (month, week) = (self.on_month_day(date), self.on_week_day(date));
        match (self.month_day.open, self.week_day.open) {
            (false, false) => month || week,
            _ => month && week,
        }
    }

    fn on_month_day(&self, date: NaiveDate) -> bool {
        let last = month_length(date);
        let first_day = date.with_day(1).map_or(0, |d| d.weekday().num_days_from_sunday());
        // The working day closest to `day` without leaving the month.
        let workday = |day: u32| match (first_day + day - 1) % 7 {
            6 if day == 1 => 3,
            6 => day - 1,
            0 if day == last => day - 2,
            0 => day + 1,
            _ => day,
        };
        self.month_day.has(date.day())
            || self.month_day.parts.iter().any(|part| match *part {
                Part::MonthEnd(before) => date.day() + before == last,
                Part::LastWorkday => date.day() == workday(last),
                Part::Workday(day) => day <= last && date.day() == workday(day),
                _ => false,
            })
    }

    fn on_week_day(&self, date: NaiveDate) -> bool {
        let today = date.weekday().num_days_from_sunday();
        self.week_day.has(today)
            || self.week_day.parts.iter().any(|part| match *part {
                Part::LastWeekDay(day) => day == today && date.day() + 7 > month_length(date),
                Part::Nth(day, nth) => day == today && date.day().div_ceil(7) == nth,
                _ => false,
            })
    }

    /// The first run after `after`, in `zone`. `None` when no date in the next 40 years fits.
    ///
    /// Clock changes: a time that is skipped in spring runs one hour later on the clock, and a
    /// time that repeats in autumn runs once, or in both hours when every hour is selected.
    pub fn next(&self, zone: Tz, after: DateTime<Utc>) -> Option<DateTime<Tz>> {
        let start = after.with_timezone(&zone).naive_local();
        let (hours, minutes, seconds) = (self.hour.values(), self.minute.values(), self.second.values());
        let mut date = start.date().pred_opt()?;
        for _ in 0..SEARCH_DAYS {
            if date.year() > LAST_YEAR as i32 {
                return None;
            }
            if self.on(date) {
                let mut repeated: Option<DateTime<Tz>> = None;
                for hour in &hours {
                    // Skip hours that are over whatever the clock change.
                    if date.and_hms_opt(*hour, 59, 59)? < start - Duration::hours(3) {
                        continue;
                    }
                    for minute in &minutes {
                        for second in &seconds {
                            let (first, again) = instants(zone, date.and_hms_opt(*hour, *minute, *second)?)?;
                            if let Some(again) = again.filter(|again| self.hour.open && *again > after) {
                                repeated = Some(repeated.map_or(again, |known| known.min(again)));
                            }
                            if first > after {
                                return Some(repeated.map_or(first, |known| known.min(first)));
                            }
                        }
                    }
                }
                if repeated.is_some() {
                    return repeated;
                }
            }
            date = date.succ_opt()?;
        }
        None
    }

    pub fn describe(&self) -> String {
        let mut phrases = self.time();
        let mut days = Vec::new();
        if !self.month_day.open {
            days.push(self.month_days());
        }
        if !self.week_day.open {
            days.push(self.week_days());
        }
        if !days.is_empty() {
            phrases.push(days.join(" or "));
        } else if phrases.first().is_some_and(|time| time.starts_with("at ") && time.contains(':')) {
            phrases.push("every day".into());
        }
        if !self.month.open {
            phrases.push(format!("in {}", self.named(&self.month)));
        }
        if !self.year.open {
            phrases.push(format!("in {}", self.named(&self.year)));
        }
        let text = phrases.join(", ");
        let mut chars = text.chars();
        chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
    }

    fn time(&self) -> Vec<String> {
        if let (Some(hours), Some(minutes), Some(seconds)) =
            (self.hour.singles(), self.minute.singles(), self.second.singles())
        {
            if hours.len() * minutes.len() * seconds.len() <= 6 {
                let mut times = Vec::new();
                for hour in &hours {
                    for minute in &minutes {
                        for second in &seconds {
                            times.push(if seconds == [0] {
                                format!("{hour:02}:{minute:02}")
                            } else {
                                format!("{hour:02}:{minute:02}:{second:02}")
                            });
                        }
                    }
                }
                return vec![format!("at {}", join(&times, "and"))];
            }
        }
        let mut phrases = Vec::new();
        if !self.second.only_zero() {
            phrases.push(clock(&self.second));
        }
        let whole_hours = phrases.is_empty() && self.minute.only_zero();
        if whole_hours && self.hour.open {
            return vec!["every hour, on the hour".into()];
        }
        if phrases.is_empty() || !self.minute.open {
            phrases.push(clock(&self.minute));
        } else if !self.second.open && !matches!(self.second.parts[..], [Part::Every(_)]) {
            phrases.push("every minute".into());
        }
        if !self.hour.open {
            phrases.push(match self.hour.parts[..] {
                [Part::Every(step)] => format!("every {step} hours from midnight"),
                [Part::Span(from, to, 1)] => format!("from {from:02}:00 to {to:02}:59"),
                [Part::One(hour)] => format!("from {hour:02}:00 to {hour:02}:59"),
                _ => {
                    let hours: Vec<_> = self.hour.values().iter().map(|h| format!("{h:02}")).collect();
                    format!("during hour{} {}", plural(hours.len()), join(&hours, "and"))
                }
            });
        }
        phrases
    }

    fn month_days(&self) -> String {
        let words = self.month_day.parts.iter().map(|part| match *part {
            Part::Every(step) => format!("every {step} days from day 1 of the month"),
            Part::From(from, step) => format!("every {step} days from day {from} of the month"),
            Part::One(day) => format!("on day {day} of the month"),
            Part::Span(from, to, 1) => format!("on days {from} to {to} of the month"),
            Part::Span(from, to, step) => format!("every {step} days from day {from} to {to} of the month"),
            Part::MonthEnd(0) => "on the last day of the month".into(),
            Part::MonthEnd(days) => format!("{days} day{} before the last day of the month", plural(days as usize)),
            Part::LastWorkday => "on the last working day of the month".into(),
            Part::Workday(day) => format!("on the working day nearest day {day} of the month"),
            Part::LastWeekDay(_) | Part::Nth(..) => String::new(),
        });
        match self.month_day.singles() {
            Some(days) if days.len() > 1 => {
                let days: Vec<_> = days.iter().map(u32::to_string).collect();
                format!("on days {} of the month", join(&days, "and"))
            }
            _ => join(&words.collect::<Vec<_>>(), "and"),
        }
    }

    fn week_days(&self) -> String {
        let mut words = Vec::new();
        if let [Part::Span(from, to, 1)] = self.week_day.parts[..] {
            words.push(format!("{} to {}", self.week_day.unit.word(from), self.week_day.unit.word(to)));
        } else {
            words.extend(self.week_day.values().iter().map(|day| self.week_day.unit.word(*day)));
        }
        words.extend(self.week_day.parts.iter().filter_map(|part| match *part {
            Part::LastWeekDay(day) => Some(format!("the last {} of the month", self.week_day.unit.word(day))),
            Part::Nth(day, nth) => {
                let place = ORDINALS.get(nth as usize - 1)?;
                Some(format!("the {place} {} of the month", self.week_day.unit.word(day)))
            }
            _ => None,
        }));
        format!("on {}", join(&words, "and"))
    }

    fn named(&self, field: &Field) -> String {
        if let [Part::Span(from, to, 1)] = field.parts[..] {
            return format!("{} to {}", field.unit.word(from), field.unit.word(to));
        }
        let values = field.values();
        match (field.unit, field.parts.first()) {
            (Unit::Year, Some(Part::Every(step))) => format!("every {step} years"),
            (Unit::Year, Some(Part::From(from, step))) => format!("every {step} years from {from}"),
            _ => join(&values.iter().map(|v| field.unit.word(*v)).collect::<Vec<_>>(), "and"),
        }
    }
}

/// A phrase for the second or minute field.
fn clock(field: &Field) -> String {
    let (unit, whole) = match field.unit {
        Unit::Second => ("second", "minute"),
        _ => ("minute", "hour"),
    };
    match field.parts[..] {
        [Part::Every(1)] => format!("every {unit}"),
        [Part::Every(step)] => format!("every {step} {unit}s"),
        [Part::From(from, step)] => format!("every {step} {unit}s from {unit} {from} of the {whole}"),
        [Part::Span(from, to, 1)] => format!("every {unit} from {from} to {to} of the {whole}"),
        [Part::Span(from, to, step)] => format!("every {step} {unit}s from {unit} {from} to {to} of the {whole}"),
        _ => {
            let values: Vec<_> = field.values().iter().map(u32::to_string).collect();
            format!("at {unit}{} {} of the {whole}", plural(values.len()), join(&values, "and"))
        }
    }
}

fn month_length(date: NaiveDate) -> u32 {
    let (year, month) = if date.month() == 12 { (date.year() + 1, 1) } else { (date.year(), date.month() + 1) };
    NaiveDate::from_ymd_opt(year, month, 1).and_then(|next| next.pred_opt()).map_or(31, |last| last.day())
}

/// The moment a wall-clock time stands for, and the second one when the clock was turned back.
fn instants(zone: Tz, time: NaiveDateTime) -> Option<(DateTime<Tz>, Option<DateTime<Tz>>)> {
    match zone.from_local_datetime(&time) {
        MappedLocalTime::Single(at) => Some((at, None)),
        MappedLocalTime::Ambiguous(first, again) => Some((first, Some(again))),
        // Skipped by a clock change: count on with the offset that applied just before it. Whole
        // days are skipped too, for example in Samoa in December 2011.
        MappedLocalTime::None => (1..=50).find_map(|half_hours| {
            let before = zone.from_local_datetime(&(time - Duration::minutes(30 * half_hours))).earliest()?;
            let utc = time - Duration::seconds(i64::from(before.offset().fix().local_minus_utc()));
            Some((zone.from_utc_datetime(&utc), None))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(text: &str) -> String {
        Cron::parse(text).unwrap_or_else(|e| panic!("{text}: {e}")).describe()
    }

    /// The next `count` runs after a UTC time, as local wall-clock text.
    fn runs(text: &str, zone: Tz, after: &str, count: usize) -> Vec<String> {
        let cron = Cron::parse(text).unwrap();
        let mut at = DateTime::parse_from_rfc3339(after).unwrap().with_timezone(&Utc);
        let mut found = vec![];
        for _ in 0..count {
            let Some(run) = cron.next(zone, at) else { break };
            at = run.with_timezone(&Utc);
            found.push(run.format("%Y-%m-%d %H:%M:%S").to_string());
        }
        found
    }

    fn next(text: &str, after: &str) -> String {
        runs(text, Tz::UTC, after, 1).pop().unwrap_or_else(|| "never".into())
    }

    #[test]
    fn descriptions() {
        for (cron, expected) in [
            ("* * * * *", "Every minute"),
            ("*/5 * * * *", "Every 5 minutes"),
            ("0 * * * *", "Every hour, on the hour"),
            ("5 * * * *", "At minute 5 of the hour"),
            ("0,30 * * * *", "At minutes 0 and 30 of the hour"),
            ("10-20 * * * *", "Every minute from 10 to 20 of the hour"),
            ("5/15 * * * *", "Every 15 minutes from minute 5 of the hour"),
            ("10-40/10 * * * *", "Every 10 minutes from minute 10 to 40 of the hour"),
            ("0 9 * * *", "At 09:00, every day"),
            ("30 9,17 * * 1-5", "At 09:30 and 17:30, on Monday to Friday"),
            ("*/10 9-17 * * mon,WED", "Every 10 minutes, from 09:00 to 17:59, on Monday and Wednesday"),
            ("* 3 * * *", "Every minute, from 03:00 to 03:59"),
            ("0 */6 * * *", "At minute 0 of the hour, every 6 hours from midnight"),
            ("0 0 1 1 *", "At 00:00, on day 1 of the month, in January"),
            ("0 0 1,15 * *", "At 00:00, on days 1 and 15 of the month"),
            ("0 0 13 * 5", "At 00:00, on day 13 of the month or on Friday"),
            ("0 0 1-7 * *", "At 00:00, on days 1 to 7 of the month"),
            ("0 0 */2 * *", "At 00:00, every 2 days from day 1 of the month"),
            ("0 0 * jan-mar *", "At 00:00, every day, in January to March"),
            ("0 0 * */3 *", "At 00:00, every day, in January, April, July and October"),
            ("0 0 * * */2", "At 00:00, on Sunday, Tuesday, Thursday and Saturday"),
            ("0 0 * * 7", "At 00:00, on Sunday"),
            ("0 0 * * fri-sun", "At 00:00, on Friday to Sunday"),
            ("0 0 L * ?", "At 00:00, on the last day of the month"),
            ("0 0 L-3 * *", "At 00:00, 3 days before the last day of the month"),
            ("0 0 LW * *", "At 00:00, on the last working day of the month"),
            ("0 0 15W * *", "At 00:00, on the working day nearest day 15 of the month"),
            ("0 0 * * 5L", "At 00:00, on the last Friday of the month"),
            ("0 0 * * 1#3", "At 00:00, on the third Monday of the month"),
            ("*/10 * * * * *", "Every 10 seconds"),
            ("* * * * * *", "Every second"),
            ("30 * * * * *", "At second 30 of the minute, every minute"),
            ("15 30 9 * * *", "At 09:30:15, every day"),
            ("0 0 9 1 1 ? 2030", "At 09:00, on day 1 of the month, in January, in 2030"),
            ("0 9 1 1 * 2030", "At 09:00, on day 1 of the month, in January, in 2030"),
            ("@weekly", "At 00:00, on Sunday"),
            ("@Hourly", "Every hour, on the hour"),
        ] {
            assert_eq!(describe(cron), expected, "{cron}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        for (cron, reason) in [
            ("", "Type a cron"),
            ("   ", "Type a cron"),
            ("* * * *", "has 4"),
            ("* * * * * * * *", "has 8"),
            ("60 * * * *", "minute must be from 0 to 59"),
            ("* 24 * * *", "hour must be"),
            ("* * 0 * *", "day of month must be"),
            ("* * 32 * *", "day of month must be"),
            ("* * * 13 *", "month must be"),
            ("* * * * 8", "day of week must be"),
            ("*/0 * * * *", "step"),
            ("*/x * * * *", "step"),
            ("*/+5 * * * *", "step"),
            ("30-10 * * * *", "backwards"),
            ("1,,2 * * * *", "missing"),
            ("? * * * *", "not a valid minute"),
            ("-5 * * * *", "not a valid minute"),
            ("99999999999 * * * *", "minute must be"),
            ("* * * foo *", "\"foo\" is not a valid month"),
            ("* * * * 1#6", "not a valid day of week"),
            ("* * L-40 * *", "not a valid day of month"),
            ("привет 😀 * * *", "not a valid minute"),
            ("@reboot", "startup"),
            ("@often", "shortcut"),
        ] {
            let error = Cron::parse(cron).err().unwrap_or_else(|| panic!("{cron} was accepted"));
            assert!(error.contains(reason), "{cron}: {error}");
        }
        assert!(Cron::parse(&"1,".repeat(400)).is_err());
    }

    #[test]
    fn next_runs() {
        let now = "2026-01-15T10:07:30Z"; // A Thursday.
        for (cron, expected) in [
            ("* * * * *", "2026-01-15 10:08:00"),
            ("*/5 * * * *", "2026-01-15 10:10:00"),
            ("7 10 * * *", "2026-01-16 10:07:00"),
            ("*/20 * * * * *", "2026-01-15 10:07:40"),
            ("30 7 10 * * *", "2026-01-16 10:07:30"),
            ("0 9 * * 1-5", "2026-01-16 09:00:00"),
            ("0 9 * * sat-sun", "2026-01-17 09:00:00"),
            ("0 0 1 */3 *", "2026-04-01 00:00:00"),
            ("0 0 31 * *", "2026-01-31 00:00:00"),
            ("0 0 29 2 *", "2028-02-29 00:00:00"),
            ("0 0 L 2 *", "2026-02-28 00:00:00"),
            ("0 0 L-1 2 *", "2026-02-27 00:00:00"),
            ("0 0 * * 5L", "2026-01-30 00:00:00"),
            ("0 0 * * 1#3", "2026-01-19 00:00:00"),
            // 31 January 2026 is a Saturday and 1 February a Sunday.
            ("0 0 LW 1 *", "2026-01-30 00:00:00"),
            ("0 0 1W 2 *", "2026-02-02 00:00:00"),
            // 1 August 2026 is a Saturday: the nearest working day may not leave the month.
            ("0 0 1W 8 *", "2026-08-03 00:00:00"),
            ("0 0 1 1 * 2030", "2030-01-01 00:00:00"),
        ] {
            assert_eq!(next(cron, now), expected, "{cron}");
        }
    }

    #[test]
    fn impossible_dates_never_run() {
        for cron in ["0 0 30 2 *", "0 0 31 4,6,9,11 *", "0 0 1 1 * 2001", "0 0 31W 2 *"] {
            assert_eq!(next(cron, "2026-01-15T10:07:30Z"), "never", "{cron}");
        }
        // 2100 is not a leap year, and the search ends in 2099.
        assert_eq!(next("0 0 29 2 *", "2096-03-01T00:00:00Z"), "never");
    }

    #[test]
    fn either_day_field_is_enough_when_both_are_set() {
        let found = runs("0 0 13 * 5", Tz::UTC, "2026-01-01T12:00:00Z", 4);
        assert_eq!(found, ["2026-01-02 00:00:00", "2026-01-09 00:00:00", "2026-01-13 00:00:00", "2026-01-16 00:00:00"]);
        // `?` and `*` leave the decision to the other field.
        assert_eq!(runs("0 0 13 * ?", Tz::UTC, "2026-01-01T12:00:00Z", 1), ["2026-01-13 00:00:00"]);
    }

    #[test]
    fn time_zones_and_clock_changes() {
        let zone = Tz::America__New_York;
        assert_eq!(runs("0 9 * * *", zone, "2026-07-01T12:59:00Z", 1), ["2026-07-01 09:00:00"]);
        assert_eq!(runs("0 9 * * *", zone, "2026-07-01T13:00:00Z", 1), ["2026-07-02 09:00:00"]);
        // On 8 March 2026 the clock jumps from 02:00 to 03:00.
        assert_eq!(
            runs("30 2 * * *", zone, "2026-03-07T12:00:00Z", 2),
            ["2026-03-08 03:30:00", "2026-03-09 02:30:00"]
        );
        // On 1 November 2026 the hour from 01:00 to 02:00 happens twice.
        let first_pass = "2026-11-01T05:10:00Z";
        assert_eq!(
            runs("30 1 * * *", zone, first_pass, 2),
            ["2026-11-01 01:30:00", "2026-11-02 01:30:00"]
        );
        assert_eq!(
            runs("*/30 * * * *", zone, first_pass, 4),
            ["2026-11-01 01:30:00", "2026-11-01 01:00:00", "2026-11-01 01:30:00", "2026-11-01 02:00:00"]
        );
        // Samoa had no 30 December 2011.
        assert!(!runs("0 12 30 12 *", Tz::Pacific__Apia, "2011-12-29T00:00:00Z", 1).is_empty());
    }
}
