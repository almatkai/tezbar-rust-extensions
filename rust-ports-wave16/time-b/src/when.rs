//! Reads times and dates written in English: "3pm", "next friday 2pm - 4pm EST", "in 3 hours",
//! "last week". Every word has to be understood; an unknown one is named in the error.
use crate::{clock, clock::Now, zones};
use chrono::{DateTime, Datelike, Days, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, Utc, Weekday};
use chrono_tz::Tz;

/// A moment, or a span when `end` is set.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
    /// The text names a day, so an answer should show it.
    pub dated: bool,
    pub with_year: bool,
}

const LIMIT: usize = 200;
const MONTHS: [&str; 12] = [
    "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november",
    "december",
];
const NUMBERS: [&str; 13] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
];
/// Words between two moments. Dashes are turned into the first one.
const UNTIL: [&str; 5] = ["to", "through", "until", "till", "til"];
const FILLER: [&str; 8] = ["at", "on", "the", "of", "@", "by", "o'clock", "oclock"];

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

fn unit(word: &str) -> Option<Unit> {
    Some(match word {
        "s" | "sec" | "secs" | "second" | "seconds" => Unit::Second,
        "m" | "min" | "mins" | "minute" | "minutes" => Unit::Minute,
        "h" | "hr" | "hrs" | "hour" | "hours" => Unit::Hour,
        "d" | "day" | "days" => Unit::Day,
        "w" | "wk" | "wks" | "week" | "weeks" => Unit::Week,
        "mo" | "month" | "months" => Unit::Month,
        "y" | "yr" | "yrs" | "year" | "years" => Unit::Year,
        _ => return None,
    })
}

fn month(word: &str) -> Option<u32> {
    let short = word.len() == 3 || word == "sept";
    let known = |name: &&str| *name == word || (short && name.starts_with(word));
    MONTHS.iter().position(known).map(|index| index as u32 + 1)
}

fn weekday(word: &str) -> Option<Weekday> {
    match word {
        "sun" | "mon" | "tue" | "tues" | "wed" | "thu" | "thur" | "thurs" | "fri" | "sat" => {}
        _ if word.ends_with("day") => {}
        _ => return None,
    }
    word.parse().ok().or(match word {
        "tues" => Some(Weekday::Tue),
        "thur" | "thurs" => Some(Weekday::Thu),
        _ => None,
    })
}

fn amount(word: &str) -> Option<f64> {
    if matches!(word, "a" | "an") {
        return Some(1.0);
    }
    if let Some(number) = NUMBERS.iter().position(|name| *name == word) {
        return Some(number as f64);
    }
    let digits = word.bytes().all(|b| b.is_ascii_digit() || b == b'.') && word.bytes().any(|b| b.is_ascii_digit());
    word.parse().ok().filter(|value: &f64| digits && (0.0..=1_000_000.0).contains(value))
}

/// Whole number of up to `length` digits.
fn whole(word: &str, length: usize) -> Option<u32> {
    let fits = (1..=length).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit());
    word.parse().ok().filter(|_| fits)
}

fn year(word: &str) -> Option<i32> {
    whole(word, 4).filter(|_| word.len() == 4).map(|year| year as i32).filter(|year| (1000..=9000).contains(year))
}

/// "2025-03-14", "2025/3/14", "3/14/2025" and "3/14", the last two with the month first.
fn numeric_date(word: &str, today: NaiveDate) -> Option<(NaiveDate, bool)> {
    let parts: Vec<&str> = if word.contains('/') { word.split('/').collect() } else { word.split('-').collect() };
    match parts[..] {
        [y, m, d] if y.len() == 4 => Some((NaiveDate::from_ymd_opt(year(y)?, whole(m, 2)?, whole(d, 2)?)?, true)),
        [m, d, y] if word.contains('/') => Some((NaiveDate::from_ymd_opt(year(y)?, whole(m, 2)?, whole(d, 2)?)?, true)),
        [m, d] if word.contains('/') => Some((nearest(whole(m, 2)?, whole(d, 2)?, today)?, false)),
        _ => None,
    }
}

/// That day in the year in which it is closest to today.
fn nearest(month: u32, day: u32, today: NaiveDate) -> Option<NaiveDate> {
    let year = today.year();
    // Eight years always hold a 29 February.
    let years = [year, year + 1, year - 1].into_iter().filter_map(|y| NaiveDate::from_ymd_opt(y, month, day));
    let close = years.min_by_key(|date| date.signed_duration_since(today).num_days().abs());
    close.or_else(|| (year..year + 8).find_map(|y| NaiveDate::from_ymd_opt(y, month, day)))
}

/// "utc+5", "gmt-03:30".
fn fixed_zone(word: &str) -> Option<i32> {
    let rest = word.strip_prefix("utc").or_else(|| word.strip_prefix("gmt"))?;
    let (sign, rest) = match rest.split_at_checked(1)? {
        ("+", rest) => (1, rest),
        ("-", rest) => (-1, rest),
        _ => return None,
    };
    let (hours, minutes) = match rest.split_once(':') {
        Some((hours, minutes)) => (whole(hours, 2)?, whole(minutes, 2)?),
        None if rest.len() == 4 => (whole(rest.get(..2)?, 2)?, whole(rest.get(2..)?, 2)?),
        None => (whole(rest, 2)?, 0),
    };
    (hours <= 14 && minutes < 60).then_some(sign * (hours * 3600 + minutes * 60) as i32)
}

/// Lower-case words. Dashes between moments become "to", and "3pm" becomes "3 pm".
fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace("a.m.", "am").replace("p.m.", "pm").replace('’', "'");
    let mut out = vec![];
    for word in text.split(|c: char| c.is_whitespace() || c == ',') {
        if word.is_empty() {
            continue;
        }
        if fixed_zone(word).is_some() || (word.contains('-') && numeric_date(word, NaiveDate::default()).is_some()) {
            out.push(word.to_owned());
            continue;
        }
        for (index, part) in word.split(['-', '–', '—']).enumerate() {
            if index > 0 {
                out.push(UNTIL[0].to_owned());
            }
            // Split where digits and letters meet.
            let mut rest = part;
            while !rest.is_empty() {
                let digit = rest.starts_with(|c: char| c.is_ascii_digit());
                let end = rest.find(|c: char| c.is_ascii_digit() != digit && !(digit && ":./".contains(c)));
                let (head, tail) = rest.split_at(end.unwrap_or(rest.len()));
                out.push(head.trim_end_matches('.').to_owned());
                rest = tail;
            }
        }
    }
    out.retain(|word| !word.is_empty());
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Zone {
    Named(Tz),
    Fixed(i32),
}

/// What the words before or after "to" say.
#[derive(Clone, Default)]
struct Side {
    date: Option<NaiveDate>,
    with_year: bool,
    time: Option<NaiveTime>,
    /// The hour was written without am, pm or minutes, so the other side may decide.
    bare: bool,
    afternoon: Option<bool>,
    /// "evening" or "morning": whether it is after noon, and the hour meant without another.
    part: Option<(bool, u32)>,
    zone: Option<Zone>,
    /// The time was written in digits, not as "noon".
    clock: bool,
    /// "now" and "in 3 hours" do not depend on the wall clock.
    exact: Option<DateTime<Utc>>,
    /// The day follows from today ("tomorrow"), so the present time is meant without another.
    follows: bool,
}

struct Reader<'a> {
    words: &'a [String],
    at: usize,
    now: NaiveDateTime,
    utc: DateTime<Utc>,
    side: Side,
}

fn too_far<T>(value: Option<T>) -> Result<T, String> {
    value.ok_or_else(|| "That date is too far away".into())
}

fn time(hour: u32, minute: u32, second: u32) -> Result<NaiveTime, String> {
    NaiveTime::from_hms_opt(hour, minute, second).ok_or_else(|| "There is no such time of day".into())
}

impl Reader<'_> {
    fn peek(&self, ahead: usize) -> &str {
        self.words.get(self.at + ahead).map_or("", String::as_str)
    }

    fn set_date(&mut self, date: NaiveDate, follows: bool) -> Result<(), String> {
        if self.side.date.is_some() {
            return Err("The text names more than one day".into());
        }
        (self.side.date, self.side.follows) = (Some(date), follows);
        Ok(())
    }

    fn set_time(&mut self, time: NaiveTime) -> Result<(), String> {
        if self.side.time.is_some() {
            return Err("The text names more than one time".into());
        }
        self.side.time = Some(time);
        Ok(())
    }

    /// The day `count` units from today; `count` may be negative.
    fn moved(&self, unit: Unit, count: i64) -> Result<NaiveDate, String> {
        let today = self.now.date();
        let days = |n: i64| {
            let size = Days::new(n.unsigned_abs());
            if n < 0 { today.checked_sub_days(size) } else { today.checked_add_days(size) }
        };
        let months = |n: i64| {
            let size = Months::new(u32::try_from(n.unsigned_abs()).ok()?);
            if n < 0 { today.checked_sub_months(size) } else { today.checked_add_months(size) }
        };
        too_far(match unit {
            Unit::Week => days(count * 7),
            Unit::Month => months(count),
            Unit::Year => months(count * 12),
            _ => days(count),
        })
    }

    /// "3 hours", "1 h 30 min", "half an hour": the parts, or nothing if no unit follows.
    fn span(&mut self) -> Option<Vec<(f64, Unit)>> {
        let start = self.at;
        let mut parts = vec![];
        loop {
            let half = self.peek(0) == "half" && matches!(self.peek(1), "a" | "an");
            let (count, length) = if half { (Some(0.5), 2) } else { (amount(self.peek(0)), 1) };
            let Some((count, unit)) = count.zip(unit(self.peek(length))) else { break };
            parts.push((count, unit));
            self.at += length + 1;
            if self.peek(0) == "and" && amount(self.peek(1)).is_some() {
                self.at += 1;
            }
        }
        if parts.is_empty() {
            self.at = start;
            return None;
        }
        Some(parts)
    }

    fn shift(&mut self, parts: &[(f64, Unit)], sign: i64) -> Result<(), String> {
        let calendar = |unit| matches!(unit, Unit::Day | Unit::Week | Unit::Month | Unit::Year);
        if let [(count, unit)] = parts {
            if calendar(*unit) && count.fract() == 0.0 {
                let date = self.moved(*unit, sign * *count as i64)?;
                return self.set_date(date, true);
            }
        }
        let mut seconds = 0.0;
        for (count, unit) in parts {
            seconds += count * match unit {
                Unit::Second => 1.0,
                Unit::Minute => 60.0,
                Unit::Hour => 3600.0,
                Unit::Day => 86_400.0,
                Unit::Week => 604_800.0,
                _ => return Err("Months and years have to be whole numbers on their own".into()),
            };
        }
        let distance = too_far(Duration::try_seconds(sign * seconds as i64))?;
        self.side.exact = Some(too_far(self.utc.checked_add_signed(distance))?);
        Ok(())
    }

    /// "next friday", "last month". `None` when neither a weekday nor a unit follows.
    fn neighbour(&mut self, which: &str) -> Result<bool, String> {
        let today = self.now.date();
        let sign = match which {
            "next" | "coming" => 1,
            "last" | "past" | "previous" => -1,
            _ => 0,
        };
        if let Some(day) = weekday(self.peek(0)) {
            self.at += 1;
            let ahead = i64::from((7 + day.num_days_from_monday() - today.weekday().num_days_from_monday()) % 7);
            // Weeks start on Monday: "next friday" is the one in the week after this.
            let shift = match which {
                "coming" if ahead == 0 => 7,
                "next" => 7 + i64::from(day.num_days_from_monday()) - i64::from(today.weekday().num_days_from_monday()),
                "last" | "past" | "previous" => ahead - 7,
                _ => ahead,
            };
            let date = self.moved(Unit::Day, shift)?;
            self.set_date(date, false)?;
            return Ok(true);
        }
        let Some(unit) = unit(self.peek(0)).filter(|u| !matches!(u, Unit::Second | Unit::Minute | Unit::Hour)) else {
            return Ok(false);
        };
        self.at += 1;
        let date = self.moved(unit, sign)?;
        self.set_date(date, true)?;
        Ok(true)
    }

    /// A day given with the name of its month: "march 14 2025", "14 march".
    fn named_day(&mut self) -> Result<bool, String> {
        let skip = |word: &str| matches!(word, "st" | "nd" | "rd" | "th" | "of");
        let from = self.at;
        let mut day = None;
        if let Some(number) = whole(self.peek(0), 2) {
            day = Some(number);
            self.at += 1;
            while skip(self.peek(0)) {
                self.at += 1;
            }
        }
        let Some(month) = month(self.peek(0)) else {
            self.at = from;
            return Ok(false);
        };
        self.at += 1;
        if day.is_none() {
            // "march 14 pm" does not exist, but "march 3 pm" does.
            if let Some(number) = whole(self.peek(0), 2).filter(|_| !matches!(self.peek(1), "am" | "pm")) {
                day = Some(number);
                self.at += 1;
                while skip(self.peek(0)) {
                    self.at += 1;
                }
            }
        }
        let day = day.unwrap_or(1);
        let named = year(self.peek(0));
        let date = match named {
            Some(year) => {
                self.at += 1;
                self.side.with_year = true;
                NaiveDate::from_ymd_opt(year, month, day)
            }
            None => nearest(month, day, self.now.date()),
        };
        self.set_date(date.ok_or("There is no such day")?, false)?;
        Ok(true)
    }

    fn clock_time(&mut self) -> Result<bool, String> {
        let word = self.peek(0).to_owned();
        let meridiem = match self.peek(1) {
            "am" | "a" => Some(false),
            "pm" | "p" => Some(true),
            _ => None,
        };
        let separator = if meridiem.is_some() && word.contains('.') { '.' } else { ':' };
        let mut parts = word.split(separator);
        let Some(hour) = parts.next().and_then(|part| whole(part, 2)) else { return Ok(false) };
        let rest: Option<Vec<u32>> = parts.map(|part| whole(part, 2).filter(|_| part.len() == 2)).collect();
        let Some(rest) = rest.filter(|rest| rest.len() <= 2) else { return Ok(false) };
        let hour = match meridiem {
            Some(_) if !(1..=12).contains(&hour) => return Err(format!("{hour} is not an hour of a 12-hour clock")),
            Some(afternoon) => hour % 12 + if afternoon { 12 } else { 0 },
            None => hour,
        };
        self.at += if meridiem.is_some() { 2 } else { 1 };
        self.side.bare = meridiem.is_none() && rest.is_empty();
        self.side.afternoon = meridiem;
        self.side.clock = true;
        let first = |index: usize| rest.get(index).copied().unwrap_or(0);
        self.set_time(time(hour, first(0), first(1))?)?;
        Ok(true)
    }

    fn holiday(&mut self) -> Result<bool, String> {
        let today = self.now.date();
        let eve = self.peek(1) == "eve";
        let (month, day, length) = match self.peek(0) {
            "christmas" | "xmas" => (12, if eve { 24 } else { 25 }, if eve || self.peek(1) == "day" { 2 } else { 1 }),
            "halloween" => (10, 31, 1),
            "new" if self.peek(1).starts_with("year") => match self.peek(2) {
                "eve" => (12, 31, 3),
                "day" => (1, 1, 3),
                _ => (1, 1, 2),
            },
            _ => return Ok(false),
        };
        self.at += length;
        let date = match year(self.peek(0)) {
            Some(year) => {
                self.at += 1;
                self.side.with_year = true;
                NaiveDate::from_ymd_opt(year, month, day)
            }
            None => nearest(month, day, today),
        };
        self.set_date(date.ok_or("There is no such day")?, false)?;
        Ok(true)
    }

    fn read(mut self) -> Result<Side, String> {
        while self.at < self.words.len() {
            let word = self.peek(0).to_owned();
            if FILLER.contains(&word.as_str()) && !(word == "the" && self.peek(1) == "day") {
                self.at += 1;
                continue;
            }
            if self.simple(&word)? {
                continue;
            }
            if word == "in" && matches!(self.peek(1), "the" | "morning" | "afternoon" | "evening") {
                self.at += 1;
                continue;
            }
            let ahead = word == "in";
            if ahead {
                self.at += 1;
            }
            if let Some(parts) = self.span() {
                let sign = match (self.peek(0), self.peek(1)) {
                    ("ago", _) => -1,
                    ("later" | "hence", _) => 1,
                    ("from", "now") => 1,
                    ("before", "now") => -1,
                    _ => 0,
                };
                self.at += match self.peek(0) {
                    _ if sign == 0 => 0,
                    "from" | "before" => 2,
                    _ => 1,
                };
                self.shift(&parts, if sign == 0 { 1 } else { sign })?;
                continue;
            }
            if ahead || !(self.numeric()? || self.named_day()? || self.holiday()? || self.clock_time()?) {
                let shown: String = self.peek(0).chars().take(40).collect();
                return Err(format!("“{}” was not understood", if shown.is_empty() { "in" } else { &shown }));
            }
        }
        Ok(self.side)
    }

    fn numeric(&mut self) -> Result<bool, String> {
        let Some((date, with_year)) = numeric_date(self.peek(0), self.now.date()) else { return Ok(false) };
        self.at += 1;
        self.side.with_year |= with_year;
        self.set_date(date, false)?;
        Ok(true)
    }

    /// Words with a meaning of their own.
    fn simple(&mut self, word: &str) -> Result<bool, String> {
        let from = self.at;
        self.at += 1;
        match word {
            "now" => self.side.exact = Some(self.utc),
            "noon" | "midday" => self.set_time(time(12, 0, 0)?)?,
            "midnight" => self.set_time(time(0, 0, 0)?)?,
            "today" => self.set_date(self.now.date(), true)?,
            "tomorrow" | "tmr" | "tmrw" => {
                let date = self.moved(Unit::Day, 1)?;
                self.set_date(date, true)?;
            }
            "yesterday" => {
                let date = self.moved(Unit::Day, -1)?;
                self.set_date(date, true)?;
            }
            "tonight" => {
                self.set_date(self.now.date(), false)?;
                self.side.part = Some((true, 22));
            }
            "the" | "day" if self.peek(if word == "the" { 1 } else { 0 }) == "after" || self.peek(if word == "the" { 1 } else { 0 }) == "before" => {
                self.at += usize::from(word == "the");
                let after = self.peek(0) == "after";
                if self.peek(1) != if after { "tomorrow" } else { "yesterday" } {
                    return Err(format!("“day {} {}” was not understood", self.peek(0), self.peek(1)));
                }
                self.at += 2;
                let date = self.moved(Unit::Day, if after { 2 } else { -2 })?;
                self.set_date(date, true)?;
            }
            "next" | "last" | "this" | "past" | "previous" | "coming" => {
                if matches!(self.peek(0), "morning" | "afternoon" | "evening" | "night") && word == "this" {
                    self.set_date(self.now.date(), false)?;
                } else if !self.neighbour(word)? {
                    return Err(format!("“{word} {}” was not understood", self.peek(0)));
                }
            }
            "morning" => self.side.part = Some((false, 6)),
            "afternoon" => self.side.part = Some((true, 15)),
            "evening" => self.side.part = Some((true, 20)),
            "night" => self.side.part = Some((true, 22)),
            "z" => self.side.zone = Some(Zone::Fixed(0)),
            _ => {
                if let Some(day) = weekday(word) {
                    let today = self.now.date().weekday();
                    let ahead = (7 + day.num_days_from_monday() - today.num_days_from_monday()) % 7;
                    let date = self.moved(Unit::Day, i64::from(ahead))?;
                    self.set_date(date, false)?;
                } else if let Some(offset) = fixed_zone(word) {
                    self.side.zone = Some(Zone::Fixed(offset));
                } else if let Some(zone) = zones::abbreviation(word).filter(|_| self.side.time.is_some()) {
                    self.side.zone = Some(Zone::Named(zone));
                } else {
                    self.at = from;
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

fn read(words: &[String], now: Now) -> Result<Side, String> {
    let reader = Reader { words, at: 0, now: now.local().naive_local(), utc: now.utc, side: Side::default() };
    let mut side = reader.read()?;
    if let Some((after_noon, usual)) = side.part {
        let noon = time(12, 0, 0)?;
        let shift = after_noon && side.clock && side.afternoon.is_none() && side.time.is_some_and(|time| time < noon);
        let typed = side.time.map(|time| if shift { time + Duration::hours(12) } else { time });
        side.time = Some(typed.unwrap_or(time(usual, 0, 0)?));
        side.bare = false;
    }
    Ok(side)
}

fn moment(side: &Side, now: Now) -> Result<DateTime<Utc>, String> {
    if let (Some(exact), None, None) = (side.exact, side.date, side.time) {
        return Ok(exact);
    }
    if side.exact.is_some() {
        return Err("Use either a time of day or a distance from now".into());
    }
    let zone = side.zone.unwrap_or(Zone::Named(now.zone));
    // "3pm EST" is today in that zone, which may be another day than here.
    let there = match zone {
        Zone::Named(zone) => now.utc.with_timezone(&zone).naive_local(),
        Zone::Fixed(offset) => (now.utc + Duration::seconds(offset.into())).naive_utc(),
    };
    let time = side.time.unwrap_or_else(|| match side.follows {
        true => there.time(),
        false => NaiveTime::from_hms_opt(12, 0, 0).unwrap_or_default(),
    });
    let wall = side.date.unwrap_or(there.date()).and_time(time);
    Ok(match zone {
        Zone::Named(zone) => clock::at(zone, wall).with_timezone(&Utc),
        Zone::Fixed(offset) => (wall - Duration::seconds(offset.into())).and_utc(),
    })
}

/// "1 - 3pm" means 1 pm, "11 - 1pm" means 11 am.
fn share_meridiem(first: &mut Side, last: &Side) {
    let (Some(start), Some(end), Some(true)) = (first.time, last.time, last.afternoon) else { return };
    let later = start + Duration::hours(12);
    if first.bare && start < later && later < end {
        first.time = Some(later);
    }
}

pub fn read_text(text: &str, now: Now) -> Result<Reading, String> {
    if text.trim().is_empty() {
        return Err("Enter a time".into());
    }
    if text.len() > LIMIT {
        return Err("The text is too long".into());
    }
    let mut words = words(text);
    let between = words.first().is_some_and(|word| word == "between");
    if between || words.first().is_some_and(|word| word == "from") {
        words.remove(0);
    }
    let split = words.iter().position(|word| UNTIL.contains(&word.as_str()) || (between && word == "and"));
    let Some(split) = split else {
        let side = read(&words, now)?;
        let start = moment(&side, now)?;
        // Hours from now can reach another day, which is then worth showing.
        let day = |at: DateTime<Utc>| at.with_timezone(&now.zone).date_naive();
        let dated = side.date.is_some() || (side.exact.is_some() && (start == now.utc || day(start) != day(now.utc)));
        return Ok(Reading { start, end: None, dated, with_year: side.with_year });
    };
    let (mut first, mut last) = (read(&words[..split], now)?, read(&words[split + 1..], now)?);
    if split == 0 || split + 1 == words.len() {
        return Err("The span needs a start and an end".into());
    }
    share_meridiem(&mut first, &last);
    let own_end = last.date.is_some() || last.exact.is_some();
    let (named_first, named_last) = (first.clone(), last.clone());
    for (from, to) in [(named_first, &mut last), (named_last, &mut first)] {
        // A day or zone named once counts for both ends.
        if to.exact.is_none() {
            if to.date.is_none() {
                (to.date, to.follows) = (from.date, from.follows);
            }
            to.zone = to.zone.or(from.zone);
        }
    }
    let start = moment(&first, now)?;
    let mut end = moment(&last, now)?;
    if end <= start {
        if own_end && first.date != last.date {
            return Err("The end is before the start".into());
        }
        // "11pm - 1am" ends on the next day.
        end += Duration::days(1);
    }
    let dated = first.date.is_some() || last.date.is_some();
    Ok(Reading { start, end: Some(end), dated, with_year: first.with_year || last.with_year })
}

/// "last week", "this month", "march 2025", "past 3 days": the whole period.
pub fn read_period(text: &str, now: Now) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    if text.len() > LIMIT {
        return None;
    }
    let words = words(text);
    let words: Vec<&str> = words.iter().map(String::as_str).skip_while(|word| matches!(*word, "the" | "in" | "during")).collect();
    let today = now.today();
    let first_of = |unit: Unit| match unit {
        Unit::Week => today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into())),
        Unit::Month => today.with_day(1),
        Unit::Year => NaiveDate::from_ymd_opt(today.year(), 1, 1),
        _ => Some(today),
    };
    let add = |date: NaiveDate, unit: Unit, count: i64| {
        let months = |n: i64| {
            let size = Months::new(u32::try_from(n.unsigned_abs()).ok()?);
            if n < 0 { date.checked_sub_months(size) } else { date.checked_add_months(size) }
        };
        match unit {
            Unit::Week => date.checked_add_signed(Duration::try_days(count.checked_mul(7)?)?),
            Unit::Day => date.checked_add_signed(Duration::try_days(count)?),
            Unit::Month => months(count),
            Unit::Year => months(count.checked_mul(12)?),
            _ => None,
        }
    };
    let whole_days = |from: NaiveDate, to: NaiveDate| {
        let start = |date: NaiveDate| clock::at(now.zone, date.and_time(NaiveTime::MIN)).with_timezone(&Utc);
        (start(from), start(to))
    };
    let period = |unit: Unit, shift: i64| {
        let from = add(first_of(unit)?, unit, shift)?;
        Some(whole_days(from, add(from, unit, 1)?))
    };
    match words[..] {
        ["today"] => period(Unit::Day, 0),
        ["yesterday"] => period(Unit::Day, -1),
        ["tomorrow"] => period(Unit::Day, 1),
        ["last" | "previous", word] => period(unit(word)?, -1),
        ["this" | "current", word] => period(unit(word)?, 0),
        ["next", word] => period(unit(word)?, 1),
        [which @ ("last" | "past" | "next"), count, word] => {
            let (count, unit) = (amount(count)?, unit(word)?);
            let near = match unit {
                Unit::Second | Unit::Minute | Unit::Hour => {
                    let size = match unit {
                        Unit::Second => 1.0,
                        Unit::Minute => 60.0,
                        _ => 3600.0,
                    };
                    let distance = Duration::try_seconds((count * size) as i64)?;
                    if which == "next" { now.utc.checked_add_signed(distance)? } else { now.utc.checked_sub_signed(distance)? }
                }
                _ if count.fract() != 0.0 => return None,
                _ => {
                    let date = add(today, unit, if which == "next" { count as i64 } else { -(count as i64) })?;
                    clock::at(now.zone, date.and_time(now.local().time())).with_timezone(&Utc)
                }
            };
            Some((near.min(now.utc), near.max(now.utc)))
        }
        [name] if year(name).is_some() => {
            let from = NaiveDate::from_ymd_opt(year(name)?, 1, 1)?;
            Some(whole_days(from, add(from, Unit::Year, 1)?))
        }
        [name] | [name, _] if month(name).is_some() => {
            let year = words.get(1).map_or(Some(None), |word| year(word).map(Some))?;
            let from = NaiveDate::from_ymd_opt(year.unwrap_or(today.year()), month(name)?, 1)?;
            Some(whole_days(from, add(from, Unit::Month, 1)?))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::tests::now;

    // Wednesday, 24 June 2026, 10:15 in Almaty (UTC+5).
    fn noted() -> Now {
        now("2026-06-24T05:15:00Z", "Asia/Almaty")
    }

    fn shown(at: DateTime<Utc>) -> String {
        at.with_timezone(&noted().zone).format("%Y-%m-%d %H:%M").to_string()
    }

    fn one(text: &str) -> String {
        match read_text(text, noted()) {
            Ok(Reading { start, end: None, .. }) => shown(start),
            Ok(Reading { start, end: Some(end), .. }) => format!("{} > {}", shown(start), shown(end)),
            Err(error) => error,
        }
    }

    #[test]
    fn times_of_day() {
        for (text, expected) in [
            ("3pm", "2026-06-24 15:00"), ("3 PM", "2026-06-24 15:00"), ("3:45 p.m.", "2026-06-24 15:45"),
            ("3.45pm", "2026-06-24 15:45"), ("15:30", "2026-06-24 15:30"), ("9", "2026-06-24 09:00"),
            ("12am", "2026-06-24 00:00"), ("12pm", "2026-06-24 12:00"), ("noon", "2026-06-24 12:00"),
            ("midnight", "2026-06-24 00:00"), ("now", "2026-06-24 10:15"), ("at 7 in the evening", "2026-06-24 19:00"),
            ("tonight at 8", "2026-06-24 20:00"), ("7:30 tonight", "2026-06-24 19:30"), ("tonight", "2026-06-24 22:00"), ("this morning", "2026-06-24 06:00"),
            ("5 o'clock", "2026-06-24 05:00"), ("tonight 10pm", "2026-06-24 22:00"), ("tomorrow morning at 9", "2026-06-25 09:00"),
        ] {
            assert_eq!(one(text), expected, "{text}");
        }
    }

    #[test]
    fn days_and_dates() {
        for (text, expected) in [
            ("tomorrow 3pm", "2026-06-25 15:00"), ("3pm tomorrow", "2026-06-25 15:00"), ("tomorrow", "2026-06-25 10:15"),
            ("the day after tomorrow at noon", "2026-06-26 12:00"), ("day before yesterday", "2026-06-22 10:15"),
            ("friday 2pm", "2026-06-26 14:00"), ("next friday 2pm", "2026-07-03 14:00"), ("next monday", "2026-06-29 12:00"),
            ("last friday 9am", "2026-06-19 09:00"), ("wednesday", "2026-06-24 12:00"), ("next week", "2026-07-01 10:15"),
            ("Mar 14, 2025 3pm", "2025-03-14 15:00"), ("14th of March 2025 at 15:00", "2025-03-14 15:00"),
            ("march 3 pm", "2026-03-01 15:00"), ("2026-07-04 9:00", "2026-07-04 09:00"), ("7/4 9am", "2026-07-04 09:00"),
            ("jan 5", "2026-01-05 12:00"), ("dec 31 2026 5pm", "2026-12-31 17:00"), ("christmas 2026 5pm", "2026-12-25 17:00"),
            ("new year's eve 2026 11pm", "2026-12-31 23:00"),
        ] {
            assert_eq!(one(text), expected, "{text}");
        }
    }

    #[test]
    fn distances_from_now() {
        for (text, expected) in [
            ("in 3 hours", "2026-06-24 13:15"), ("1h30m", "2026-06-24 11:45"), ("half an hour ago", "2026-06-24 09:45"),
            ("2 days from now", "2026-06-26 10:15"), ("in 2 days at 3pm", "2026-06-26 15:00"),
            ("in a month", "2026-07-24 10:15"), ("a year ago", "2025-06-24 10:15"), ("in 1.5 hours", "2026-06-24 11:45"),
        ] {
            assert_eq!(one(text), expected, "{text}");
        }
        let dated = |text: &str| read_text(text, noted()).unwrap().dated;
        assert!(!dated("in 3 hours") && dated("in 20 hours") && dated("now") && !dated("3pm") && dated("friday 3pm"));
    }

    #[test]
    fn spans() {
        for (text, expected) in [
            ("1pm - 3pm", "2026-06-24 13:00 > 2026-06-24 15:00"), ("1-3pm", "2026-06-24 13:00 > 2026-06-24 15:00"),
            ("11 – 1pm", "2026-06-24 11:00 > 2026-06-24 13:00"), ("1pm to 3pm", "2026-06-24 13:00 > 2026-06-24 15:00"),
            ("11pm through 1am", "2026-06-24 23:00 > 2026-06-25 01:00"),
            ("from 9:00 until 17:30", "2026-06-24 09:00 > 2026-06-24 17:30"),
            ("9pm - 11pm thursday", "2026-06-25 21:00 > 2026-06-25 23:00"),
            ("next friday 1pm - 3pm", "2026-07-03 13:00 > 2026-07-03 15:00"),
            ("between monday and wednesday", "The end is before the start"),
            ("between 2026-01-01 and 2026-01-31", "2026-01-01 12:00 > 2026-01-31 12:00"),
            ("now to 5pm", "2026-06-24 10:15 > 2026-06-24 17:00"), ("1pm -", "The span needs a start and an end"),
        ] {
            assert_eq!(one(text), expected, "{text}");
        }
    }

    #[test]
    fn zones_in_the_text() {
        // Nine in the morning in New York is six in the evening in Almaty.
        assert_eq!(one("9am EST"), "2026-06-24 18:00");
        assert_eq!(one("9am today UTC+2"), "2026-06-24 12:00");
        assert_eq!(one("9:30 gmt-3:30"), "2026-06-24 18:00");
        assert_eq!(one("1pm - 3pm UTC"), "2026-06-24 18:00 > 2026-06-24 20:00");
    }

    #[test]
    fn nonsense_is_named_and_never_panics() {
        assert_eq!(one("lunch"), "“lunch” was not understood");
        assert_eq!(one("25:00"), "There is no such time of day");
        assert_eq!(one("13pm"), "13 is not an hour of a 12-hour clock");
        assert_eq!(one("february 30"), "There is no such day");
        assert_eq!(one("monday tuesday"), "The text names more than one day");
        assert_eq!(one("in 999999 years"), "That date is too far away");
        for text in [
            "", " ", "-", "–––", "3p", "::", "завтра в 3", "😀 3pm", "utc+", "utc+é", "ut", "1e9 days", "in", "next", "the",
            "day after", "9999999999", "3/14/", "/", "...", "2026-99-99", "a", "half", "between and", "from", "0am", "in 5",
        ] {
            let _ = one(text);
            let _ = read_period(text, noted());
        }
        assert_eq!(one(&"9".repeat(300)), "The text is too long");
    }

    #[test]
    fn periods() {
        let span = |text: &str| read_period(text, noted()).map(|(a, b)| format!("{} > {}", shown(a), shown(b)));
        for (text, expected) in [
            ("last week", "2026-06-15 00:00 > 2026-06-22 00:00"), ("this month", "2026-06-01 00:00 > 2026-07-01 00:00"),
            ("next year", "2027-01-01 00:00 > 2028-01-01 00:00"), ("today", "2026-06-24 00:00 > 2026-06-25 00:00"),
            ("the past 3 days", "2026-06-21 10:15 > 2026-06-24 10:15"), ("next 2 hours", "2026-06-24 10:15 > 2026-06-24 12:15"),
            ("February 2024", "2024-02-01 00:00 > 2024-03-01 00:00"), ("2025", "2025-01-01 00:00 > 2026-01-01 00:00"),
        ] {
            assert_eq!(span(text).as_deref(), Some(expected), "{text}");
        }
        assert_eq!(span("3pm"), None);
        assert_eq!(span("march madness"), None);
    }

    #[test]
    fn days_with_a_clock_change_keep_the_wall_time() {
        let now = now("2026-03-28T12:00:00Z", "Europe/Berlin");
        let start = read_text("tomorrow", now).unwrap().start;
        assert_eq!(start.to_rfc3339(), "2026-03-29T11:00:00+00:00");
    }
}
