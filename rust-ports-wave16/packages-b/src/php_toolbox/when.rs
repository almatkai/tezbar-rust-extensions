//! Reads dates the way people type them: "tomorrow at 5pm", "next friday", "3 weeks ago",
//! "Dec 25 2026", "2026-12-25T10:30:00+05:00", or a Unix timestamp.
//!
//! A date without a time means noon of that day, and a distance such as "in 3 days" keeps the
//! current time, as in the original extension.
use chrono::{DateTime, Datelike, Duration, FixedOffset, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Weekday};
use std::iter::Peekable;
use std::vec::IntoIter;

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    /// Seconds, minutes, hours: this many seconds.
    Seconds(i64),
    Days(i64),
    Months(i64),
}

#[derive(Default)]
struct Found {
    date: Option<NaiveDate>,
    /// Set for "today" and the like: the time stays as it is now.
    current_time: bool,
    time: Option<NaiveTime>,
    zone: Option<FixedOffset>,
    shifts: Vec<(f64, Unit)>,
}

type Words = Peekable<IntoIter<String>>;

/// The moment a wall clock shows this time. Where the clock is put forward, the hour that does
/// not exist counts from the change.
pub fn resolve<T: TimeZone>(zone: &T, wall: NaiveDateTime) -> Option<DateTime<T>> {
    zone.from_local_datetime(&wall)
        .earliest()
        .or_else(|| zone.from_local_datetime(&wall.checked_add_signed(Duration::hours(1))?).earliest())
}

pub fn add_months(day: NaiveDate, months: i64) -> Option<NaiveDate> {
    let count = Months::new(u32::try_from(months.unsigned_abs()).ok()?);
    if months < 0 { day.checked_sub_months(count) } else { day.checked_add_months(count) }
}

fn clock(hour: u32, minute: u32, second: u32) -> Option<NaiveTime> {
    NaiveTime::from_hms_opt(hour, minute, second)
}

fn unit(word: &str) -> Option<Unit> {
    let one = word.strip_suffix('s').filter(|w| w.len() > 1).unwrap_or(word);
    Some(match one {
        "s" | "sec" | "second" => Unit::Seconds(1),
        "m" | "min" | "minute" => Unit::Seconds(60),
        "h" | "hr" | "hour" => Unit::Seconds(3600),
        "d" | "day" => Unit::Days(1),
        "w" | "wk" | "week" => Unit::Days(7),
        "fortnight" => Unit::Days(14),
        "mo" | "month" => Unit::Months(1),
        "y" | "yr" | "year" => Unit::Months(12),
        _ => return None,
    })
}

fn weekday(word: &str) -> Option<Weekday> {
    match word {
        "mon" | "monday" | "tue" | "tues" | "tuesday" | "wed" | "wednesday" | "thu" | "thur" | "thurs" | "thursday" | "fri"
        | "friday" | "sat" | "saturday" | "sun" | "sunday" => word.get(..3)?.parse().ok(),
        _ => None,
    }
}

fn month(word: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december",
    ];
    let word = word.trim_end_matches('.');
    if word == "sept" {
        return Some(9);
    }
    let index = NAMES.iter().position(|name| *name == word || (word.len() == 3 && name.starts_with(word)))?;
    u32::try_from(index).ok().map(|i| i + 1)
}

fn amount(word: &str) -> Option<f64> {
    const WORDS: [&str; 13] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    if matches!(word, "a" | "an") {
        return Some(1.0);
    }
    if let Some(index) = WORDS.iter().position(|w| *w == word) {
        return Some(index as f64);
    }
    let digits = word.strip_prefix(['+', '-']).unwrap_or(word);
    let numeric = digits.starts_with(|c: char| c.is_ascii_digit()) && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    word.parse().ok().filter(|_| numeric && digits.len() <= 10)
}

/// `3d`, `+2weeks`.
fn amount_with_unit(word: &str) -> Option<(f64, Unit)> {
    let start = word.find(|c: char| c.is_ascii_alphabetic()).filter(|at| *at > 0)?;
    Some((amount(&word[..start])?, unit(&word[start..])?))
}

/// The day of a month, also as `25th`.
fn day_number(word: &str) -> Option<u32> {
    let digits = word.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    matches!(&word[digits.len()..], "" | "st" | "nd" | "rd" | "th").then_some(())?;
    digits.parse().ok().filter(|day| (1..=31).contains(day) && digits.len() <= 2)
}

fn year(word: &str) -> Option<i32> {
    word.parse().ok().filter(|year| word.len() == 4 && (1000..=9999).contains(year))
}

/// Without a year, the occurrence nearest to today.
fn nearest(month: u32, day: u32, today: NaiveDate) -> Option<NaiveDate> {
    (-1..=1)
        .filter_map(|shift| NaiveDate::from_ymd_opt(today.year() + shift, month, day))
        .min_by_key(|date| (*date - today).num_days().abs())
}

/// `2026-12-25`, `2026/12/25`, `12/25/2026`, `25.12.2026`, `12/25`.
fn numeric_date(word: &str, today: NaiveDate) -> Option<NaiveDate> {
    let separator = ['-', '/', '.'].into_iter().find(|s| word.matches(*s).count() >= 1)?;
    let parts: Vec<&str> = word.split(separator).collect();
    if !(2..=3).contains(&parts.len()) || !parts.iter().all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let numbers: Vec<u32> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    if parts[0].len() == 4 {
        return NaiveDate::from_ymd_opt(i32::try_from(numbers[0]).ok()?, *numbers.get(1)?, *numbers.get(2)?);
    }
    // American order, unless the dots or the numbers say otherwise.
    let (mut month, mut day) = (numbers[0], numbers[1]);
    if separator == '.' || month > 12 {
        (month, day) = (day, month);
    }
    let Some(year) = numbers.get(2) else {
        return if separator == '-' { None } else { nearest(month, day, today) };
    };
    let year = match parts[2].len() {
        4 => *year,
        2 if *year < 50 => 2000 + year,
        2 => 1900 + year,
        _ => return None,
    };
    NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)
}

fn offset(word: &str) -> Option<FixedOffset> {
    let hours = match word {
        "z" | "utc" | "gmt" | "wet" => 0,
        "est" | "cdt" => -5,
        "edt" => -4,
        "cst" | "mdt" => -6,
        "mst" | "pdt" => -7,
        "pst" => -8,
        "cet" | "bst" => 1,
        "cest" | "eet" => 2,
        "eest" | "msk" => 3,
        "ist" => return FixedOffset::east_opt(19_800),
        "jst" => 9,
        _ => {
            let word = word.strip_prefix("utc").or_else(|| word.strip_prefix("gmt")).unwrap_or(word);
            let digits = word.strip_prefix(['+', '-'])?.replace(':', "");
            if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let number: i32 = digits.parse().ok()?;
            let (hours, minutes) = if digits.len() <= 2 { (number, 0) } else { (number / 100, number % 100) };
            let seconds = (hours * 60 + minutes) * 60;
            if hours > 14 || minutes > 59 {
                return None;
            }
            return FixedOffset::east_opt(if word.starts_with('-') { -seconds } else { seconds });
        }
    };
    FixedOffset::east_opt(hours * 3600)
}

/// `17:30`, `17:30:05.123`, `5pm`, `5:30pm`, each also with a zone at its end.
fn time(word: &str) -> Option<(NaiveTime, Option<FixedOffset>)> {
    let end = word.find(|c: char| !c.is_ascii_digit() && c != ':').unwrap_or(word.len());
    let (digits, mut rest) = word.split_at(end);
    let numbers: Vec<u32> = digits.split(':').map(|n| n.parse().ok().filter(|_| n.len() <= 2)).collect::<Option<_>>()?;
    if numbers.len() > 3 {
        return None;
    }
    let part = |index: usize| numbers.get(index).copied().unwrap_or_default();
    if let Some(fraction) = rest.strip_prefix('.').filter(|_| numbers.len() == 3) {
        rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let mut hour = part(0);
    let half = rest.replace('.', "");
    let half = if half.starts_with("am") || half.starts_with("pm") { half } else { String::new() };
    if half.is_empty() {
        if numbers.len() < 2 {
            return None;
        }
    } else {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + if half.starts_with("pm") { 12 } else { 0 };
        rest = "";
        if half.len() > 2 {
            return Some((clock(hour, part(1), part(2))?, Some(offset(&half[2..])?)));
        }
    }
    let zone = if rest.is_empty() { None } else { Some(offset(rest)?) };
    Some((clock(hour, part(1), part(2))?, zone))
}

impl Found {
    fn set_date(&mut self, date: Option<NaiveDate>) -> Option<()> {
        if self.date.is_some() {
            return None;
        }
        self.date = Some(date?);
        Some(())
    }

    fn set_time(&mut self, time: Option<NaiveTime>) -> Option<()> {
        if self.time.is_some() {
            return None;
        }
        self.time = Some(time?);
        Some(())
    }

    /// "next friday", "last month", "this evening".
    fn relative(&mut self, which: &str, words: &mut Words, now: NaiveDateTime) -> Option<()> {
        let word = words.next()?;
        let today = now.date();
        let step = match which {
            "next" => 1,
            "this" => 0,
            _ => -1,
        };
        if let Some(day) = weekday(&word) {
            let (from, to) = (i64::from(today.weekday().num_days_from_monday()), i64::from(day.num_days_from_monday()));
            let days = match step {
                // The day in the next week, which starts on Monday.
                1 => 7 - from + to,
                0 => (to - from).rem_euclid(7),
                _ => -((from - to - 1).rem_euclid(7) + 1),
            };
            return self.set_date(today.checked_add_signed(Duration::days(days)));
        }
        if let Some(unit) = unit(&word).filter(|_| word.len() > 2) {
            self.shifts.push((f64::from(step), unit));
            return Some(());
        }
        let shift = if step == -1 && word == "night" { -1 } else { 0 };
        self.set_date(today.checked_add_signed(Duration::days(shift)))?;
        self.part_of_day(&word)
    }

    fn part_of_day(&mut self, word: &str) -> Option<()> {
        let hour = match word {
            "noon" | "midday" => 12,
            "midnight" => 0,
            "morning" => 6,
            "afternoon" => 15,
            "evening" => 20,
            "night" => 22,
            _ => return None,
        };
        self.set_time(clock(hour, 0, 0))
    }

    /// "december 25 2026", "december 2026", "december".
    fn month_first(&mut self, month: u32, words: &mut Words, today: NaiveDate) -> Option<()> {
        words.next_if(|w| w == "the");
        let day = words.peek().and_then(|w| day_number(w));
        if day.is_some() {
            words.next();
        }
        self.with_year(month, day.unwrap_or(1), words, today)
    }

    fn with_year(&mut self, month: u32, day: u32, words: &mut Words, today: NaiveDate) -> Option<()> {
        let year = words.peek().and_then(|w| year(w));
        if year.is_some() {
            words.next();
        }
        self.set_date(match year {
            Some(year) => NaiveDate::from_ymd_opt(year, month, day),
            None => nearest(month, day, today),
        })
    }

    fn word(&mut self, word: &str, words: &mut Words, now: NaiveDateTime) -> Option<()> {
        let today = now.date();
        let current = |days: i64| today.checked_add_signed(Duration::days(days));
        match word {
            "now" | "today" | "tomorrow" | "yesterday" => {
                self.current_time = true;
                return self.set_date(current(match word {
                    "tomorrow" => 1,
                    "yesterday" => -1,
                    _ => 0,
                }));
            }
            "tonight" => {
                self.set_date(current(0))?;
                return self.part_of_day("night");
            }
            "next" | "last" | "past" | "previous" | "this" => return self.relative(word, words, now),
            "ago" => {
                // Belongs to every distance named so far.
                if self.shifts.is_empty() {
                    return None;
                }
                self.shifts.iter_mut().for_each(|shift| shift.0 = -shift.0);
                return Some(());
            }
            "from" | "later" | "hence" => {
                let usable = !self.shifts.is_empty() && (word != "from" || words.next_if(|w| w == "now").is_some());
                return usable.then_some(());
            }
            "half" => {
                words.next_if(|w| w == "a" || w == "an");
                let unit = words.next().and_then(|w| unit(&w))?;
                self.shifts.push((0.5, unit));
                return Some(());
            }
            _ => {}
        }
        if self.part_of_day(word).is_some() {
            return Some(());
        }
        if let Some(day) = weekday(word) {
            // The nearest one, before or after today.
            let (from, to) = (i64::from(today.weekday().num_days_from_monday()), i64::from(day.num_days_from_monday()));
            let ahead = (to - from).rem_euclid(7);
            return self.set_date(current(if ahead > 3 { ahead - 7 } else { ahead }));
        }
        if let Some(month) = month(word) {
            return self.month_first(month, words, today);
        }
        if let Some(day) = day_number(word) {
            words.next_if(|w| w == "of");
            if let Some(month) = words.peek().and_then(|w| month(w)) {
                words.next();
                return self.with_year(month, day, words, today);
            }
        }
        // Before the dates, since 1.5 can also be one.
        if let Some(count) = amount(word) {
            if let Some(unit) = words.peek().and_then(|w| unit(w)) {
                words.next();
                self.shifts.push((count, unit));
                return Some(());
            }
        }
        if let Some(date) = numeric_date(word, today) {
            return self.set_date(Some(date));
        }
        // "2026-12-25t10:30:00z"
        if let Some((date, rest)) = word.split_once('t') {
            if let (Some(date), Some((time, zone))) = (numeric_date(date, today), time(rest)) {
                self.set_date(Some(date))?;
                self.zone = zone;
                return self.set_time(Some(time));
            }
        }
        let halved = words.peek().map(|w| w.replace('.', "")).filter(|w| w == "am" || w == "pm");
        if let Some(half) = halved {
            words.next();
            let (time, _) = time(&format!("{word}{half}"))?;
            return self.set_time(Some(time));
        }
        if let Some((time, zone)) = time(word) {
            self.zone = self.zone.or(zone);
            return self.set_time(Some(time));
        }
        if let Some(shift) = amount_with_unit(word) {
            self.shifts.push(shift);
            return Some(());
        }
        if self.time.is_some() && self.zone.is_none() {
            self.zone = Some(offset(word)?);
            return Some(());
        }
        None
    }

    fn moment<T: TimeZone>(self, now: &DateTime<T>) -> Option<DateTime<T>> {
        let (mut moment, mut day_shift) = (now.clone(), false);
        for (count, unit) in &self.shifts {
            if count.abs() > 1e10 {
                return None;
            }
            moment = match unit {
                Unit::Seconds(size) => moment.checked_add_signed(Duration::seconds((count * *size as f64).round() as i64))?,
                // A part of a day is hours; whole days keep the time on the clock.
                Unit::Days(size) if (count * *size as f64).fract() != 0.0 => {
                    moment.checked_add_signed(Duration::seconds((count * *size as f64 * 86_400.0).round() as i64))?
                }
                Unit::Days(size) => {
                    day_shift = true;
                    let days = Duration::try_days((count * *size as f64) as i64)?;
                    resolve(&now.timezone(), moment.naive_local().checked_add_signed(days)?)?
                }
                Unit::Months(size) => {
                    day_shift = true;
                    let months = count * *size as f64;
                    if months.fract() != 0.0 {
                        return None;
                    }
                    let wall = moment.naive_local();
                    resolve(&now.timezone(), add_months(wall.date(), months as i64)?.and_time(wall.time()))?
                }
            };
        }
        if self.date.is_none() && self.time.is_none() {
            return (!self.shifts.is_empty()).then_some(moment);
        }
        if self.date.is_some() && !self.shifts.is_empty() {
            // "tomorrow + 2 hours" would need a starting point; only a time can join a distance.
            return None;
        }
        if self.date.is_none() && !self.shifts.is_empty() && !day_shift {
            return None;
        }
        let wall = moment.naive_local();
        let time = match self.time {
            Some(time) => time,
            None if self.current_time => wall.time(),
            None => clock(12, 0, 0)?,
        };
        let wall = self.date.unwrap_or(wall.date()).and_time(time);
        match self.zone {
            Some(zone) => Some(resolve(&zone, wall)?.with_timezone(&now.timezone())),
            None => resolve(&now.timezone(), wall),
        }
    }
}

/// Seconds, or milliseconds when there are thirteen digits.
pub fn timestamp(text: &str) -> Option<i64> {
    let text = text.trim().trim_start_matches('@');
    let digits = text.strip_prefix('-').unwrap_or(text);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: i64 = text.parse().ok()?;
    match digits.len() {
        9..=10 => Some(number),
        13 => Some(number.div_euclid(1000)),
        _ => None,
    }
}

pub fn parse<T: TimeZone>(text: &str, now: &DateTime<T>) -> Option<DateTime<T>> {
    if let Some(seconds) = timestamp(text) {
        return now.timezone().timestamp_opt(seconds, 0).single();
    }
    let text = text.to_lowercase().replace([',', '\u{00A0}'], " ");
    let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    if words.len() > 20 {
        return None;
    }
    let mut words = words.into_iter().peekable();
    let mut found = Found::default();
    let wall = now.naive_local();
    while let Some(word) = words.next() {
        match word.as_str() {
            "at" | "@" => {
                // "at 9" is an hour; elsewhere a bare number says nothing.
                if let Some(hour) = words.peek().and_then(|w| w.parse::<u32>().ok()).filter(|h| *h < 24) {
                    words.next();
                    let half = words.next_if(|w| matches!(w.replace('.', "").as_str(), "am" | "pm"));
                    let time = match half {
                        Some(half) => time(&format!("{hour}{half}"))?.0,
                        None => clock(hour, 0, 0)?,
                    };
                    found.set_time(Some(time))?;
                }
            }
            "on" | "in" | "the" | "and" | "of" => {}
            word => found.word(word, &mut words, wall)?,
        }
    }
    found.moment(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thursday, the day of the tests.
    fn read(text: &str) -> Option<String> {
        let zone: chrono_tz::Tz = "Europe/Berlin".parse().unwrap();
        let now = zone.with_ymd_and_hms(2026, 12, 24, 15, 4, 5).unwrap();
        parse(text, &now).map(|t| t.format("%a %Y-%m-%d %H:%M:%S %z").to_string())
    }

    #[test]
    fn everyday_phrases() {
        for (text, expected) in [
            ("now", "Thu 2026-12-24 15:04:05 +0100"),
            ("Tomorrow", "Fri 2026-12-25 15:04:05 +0100"),
            ("tomorrow at 5pm", "Fri 2026-12-25 17:00:00 +0100"),
            ("yesterday 5:30 p.m.", "Wed 2026-12-23 17:30:00 +0100"),
            ("tonight", "Thu 2026-12-24 22:00:00 +0100"),
            ("this evening", "Thu 2026-12-24 20:00:00 +0100"),
            ("tomorrow morning", "Fri 2026-12-25 06:00:00 +0100"),
            ("noon", "Thu 2026-12-24 12:00:00 +0100"),
            ("at 9", "Thu 2026-12-24 09:00:00 +0100"),
            ("friday", "Fri 2026-12-25 12:00:00 +0100"),
            ("monday", "Mon 2026-12-21 12:00:00 +0100"),
            ("next friday", "Fri 2027-01-01 12:00:00 +0100"),
            ("next monday at 8:15", "Mon 2026-12-28 08:15:00 +0100"),
            ("last thursday", "Thu 2026-12-17 12:00:00 +0100"),
            ("last wednesday", "Wed 2026-12-23 12:00:00 +0100"),
            ("this thursday", "Thu 2026-12-24 12:00:00 +0100"),
            ("next week", "Thu 2026-12-31 15:04:05 +0100"),
            ("last month", "Tue 2026-11-24 15:04:05 +0100"),
            ("next year", "Fri 2027-12-24 15:04:05 +0100"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn distances() {
        for (text, expected) in [
            ("in 3 days", "Sun 2026-12-27 15:04:05 +0100"),
            ("3 days ago", "Mon 2026-12-21 15:04:05 +0100"),
            ("2 weeks from now", "Thu 2027-01-07 15:04:05 +0100"),
            ("in 3 days at 17:00", "Sun 2026-12-27 17:00:00 +0100"),
            ("in 1 hour and 30 minutes", "Thu 2026-12-24 16:34:05 +0100"),
            ("half an hour ago", "Thu 2026-12-24 14:34:05 +0100"),
            ("an hour later", "Thu 2026-12-24 16:04:05 +0100"),
            ("+2 months", "Wed 2027-02-24 15:04:05 +0100"),
            ("-1 week", "Thu 2026-12-17 15:04:05 +0100"),
            ("90m", "Thu 2026-12-24 16:34:05 +0100"),
            ("1.5 days ago", "Wed 2026-12-23 03:04:05 +0100"),
            // Summer time: the time on the clock stays.
            ("six months ago", "Wed 2026-06-24 15:04:05 +0200"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn exact_dates() {
        for (text, expected) in [
            ("2026-02-28", "Sat 2026-02-28 12:00:00 +0100"),
            ("2026-07-01 08:30", "Wed 2026-07-01 08:30:00 +0200"),
            ("2026-07-01T08:30:15.250Z", "Wed 2026-07-01 10:30:15 +0200"),
            ("2026-07-01T08:30:00+05:30", "Wed 2026-07-01 05:00:00 +0200"),
            ("12/25/2026", "Fri 2026-12-25 12:00:00 +0100"),
            ("25/12/2026", "Fri 2026-12-25 12:00:00 +0100"),
            ("25.12.2026", "Fri 2026-12-25 12:00:00 +0100"),
            ("1/2", "Sat 2027-01-02 12:00:00 +0100"),
            ("Dec 25, 2026", "Fri 2026-12-25 12:00:00 +0100"),
            ("the 25th of December 2026 at 6 pm", "Fri 2026-12-25 18:00:00 +0100"),
            ("March 2027", "Mon 2027-03-01 12:00:00 +0100"),
            ("jan 5", "Tue 2027-01-05 12:00:00 +0100"),
            ("5 nov 10pm PST", "Fri 2026-11-06 07:00:00 +0100"),
            ("1700000000", "Tue 2023-11-14 23:13:20 +0100"),
            ("@1700000000", "Tue 2023-11-14 23:13:20 +0100"),
            ("1700000000123", "Tue 2023-11-14 23:13:20 +0100"),
            // This hour does not exist in Berlin.
            ("2026-03-29 02:30", "Sun 2026-03-29 03:30:00 +0200"),
        ] {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn other_text_is_not_a_date() {
        let long = "9".repeat(5000);
        let words = "in 1 day ".repeat(500);
        for text in ["", " ", "at", "in", "the", "ago", "from now", "next", "next to", "last", "hello", "dec 32", "2026-02-30", "2026-13-01",
            "25:00", "12:60", "13pm", "0am", "5", "42", "tomorrow yesterday", "5pm 6pm", "\u{0437}\u{0430}\u{0432}\u{0442}\u{0440}\u{0430}", "\u{1F389}",
            "+", "-", "+99:99", "99999999999 years", "9999999999 years ago", "in 9999999999 days", "1/2/3/4", "a", "half", "t", "2026-01-01t", "5\u{00E9}pm", long.as_str(), words.as_str()] {
            assert_eq!(read(text), None, "{text:.40}");
        }
    }
}
