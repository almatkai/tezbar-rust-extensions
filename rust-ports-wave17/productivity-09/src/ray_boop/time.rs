//! Reads dates in as many spellings as JavaScript does in V8, the engine of the original.
use super::{codes::number, words::trimmed, Script};
use crate::kit::js_number;
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};

/// The last moment JavaScript knows, in both directions.
const LIMIT: f64 = 8.64e15;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    /// A number and how many digits it has.
    Number(i64, usize),
    Month(i64),
    /// AM or PM with the hours it adds.
    Half(i64),
    /// A time zone with its hours.
    Zone(i64),
    /// The T between date and time.
    Between,
    /// A word without a meaning.
    Word,
    Space,
    Sign(char),
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

fn word(text: &str) -> Token {
    let text = text.to_ascii_lowercase();
    if let Some(month) = text.get(..3).and_then(|start| MONTHS.iter().position(|month| *month == start)) {
        return Token::Month(month as i64 + 1);
    }
    match text.as_str() {
        "am" => Token::Half(0),
        "pm" => Token::Half(12),
        "z" | "ut" | "utc" | "gmt" => Token::Zone(0),
        "edt" => Token::Zone(-4),
        "est" | "cdt" => Token::Zone(-5),
        "cst" | "mdt" => Token::Zone(-6),
        "mst" | "pdt" => Token::Zone(-7),
        "pst" => Token::Zone(-8),
        "t" => Token::Between,
        _ => Token::Word,
    }
}

/// Text in brackets is no part of a date.
fn tokens(text: &str) -> Vec<Token> {
    let mut found = vec![];
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let end = |inside: fn(char) -> bool| rest.find(|c| !inside(c)).unwrap_or(rest.len());
        let used = if first.is_ascii_digit() {
            let end = end(|c| c.is_ascii_digit());
            // Only nine digits count, which is more than any year needs.
            let digits = rest[..end].trim_start_matches('0');
            found.push(Token::Number(digits[..digits.len().min(9)].parse().unwrap_or(0), end));
            end
        } else if first.is_ascii_alphabetic() {
            let end = end(|c| c.is_ascii_alphabetic());
            found.push(word(&rest[..end]));
            end
        } else if super::words::blank(first) {
            found.push(Token::Space);
            end(super::words::blank)
        } else if first == '(' {
            let mut depth = 0;
            let close = rest.char_indices().find(|(_, c)| {
                depth += i32::from(*c == '(') - i32::from(*c == ')');
                depth == 0
            });
            close.map_or(rest.len(), |(at, _)| at + 1)
        } else {
            found.push(Token::Sign(first));
            first.len_utf8()
        };
        rest = &rest[used..];
    }
    found
}

/// A fraction of a second as milliseconds.
fn thousandths(value: i64, digits: usize) -> i64 {
    match digits {
        1 => value * 100,
        2 => value * 10,
        3 => value,
        // `value` holds nine digits at most.
        _ => value / 10i64.pow(u32::try_from(digits.min(9)).unwrap_or(9) - 3),
    }
}

#[derive(Debug, Default)]
struct Parts {
    day: Vec<i64>,
    month: Option<i64>,
    time: Vec<i64>,
    half: Option<i64>,
    /// Sign, hours and minutes.
    zone: (Option<i64>, Option<i64>, Option<i64>),
    iso: bool,
}

impl Parts {
    /// The next part of a time, if the number fits there.
    fn expects(&self, value: i64) -> bool {
        match self.time.len() {
            1 | 2 => (0..60).contains(&value),
            3 => (0..1000).contains(&value),
            _ => false,
        }
    }

    fn zone(&mut self, hours: i64) {
        self.zone = (Some(if hours < 0 { -1 } else { 1 }), Some(hours.abs()), Some(0));
    }

    fn finish(&mut self) {
        self.time.resize(4, 0);
    }

    /// `2020-06-19T10:30:00.5+02:00` and its shorter forms, from the start. Gives the place where the
    /// free form has to go on, or an error when the text is wrong for certain.
    fn iso(&mut self, tokens: &[Token]) -> Result<usize, ()> {
        let fixed = |at: usize, digits: usize| match tokens.get(at) {
            Some(Token::Number(value, length)) if *length == digits => Some(*value),
            _ => None,
        };
        let sign = |at: usize, wanted: char| tokens.get(at) == Some(&Token::Sign(wanted));
        let mut at = match (tokens.first(), fixed(0, 4), fixed(1, 6)) {
            (_, Some(year), _) => {
                self.day.push(year);
                1
            }
            (Some(Token::Sign(sign @ ('+' | '-'))), _, Some(year)) if *sign == '+' || year != 0 => {
                self.day.push(if *sign == '-' { -year } else { year });
                2
            }
            _ => return Ok(0),
        };
        for most in [12, 31] {
            if !sign(at, '-') {
                break;
            }
            let Some(value) = fixed(at + 1, 2).filter(|value| (1..=most).contains(value)) else { return Ok(at + 1) };
            self.day.push(value);
            at += 2;
        }
        if tokens.get(at) != Some(&Token::Between) {
            if at < tokens.len() {
                return Ok(at);
            }
            // A date alone means midnight in Greenwich, one with a time the time here.
            self.zone(0);
            self.iso = true;
            return Ok(at);
        }
        let hour = fixed(at + 1, 2).filter(|hour| (0..=24).contains(hour)).ok_or(())?;
        let fits = |value: &i64| (0..if hour == 24 { 1 } else { 60 }).contains(value);
        let minute = fixed(at + 3, 2).filter(fits).filter(|_| sign(at + 2, ':')).ok_or(())?;
        self.time = vec![hour, minute];
        at += 4;
        if sign(at, ':') {
            self.time.push(fixed(at + 1, 2).filter(fits).ok_or(())?);
            at += 2;
            if sign(at, '.') {
                let Some(Token::Number(value, digits)) = tokens.get(at + 1) else { return Err(()) };
                if hour == 24 && *value > 0 {
                    return Err(());
                }
                self.time.push(thousandths(*value, *digits));
                at += 2;
            }
        }
        match tokens.get(at) {
            Some(Token::Zone(0)) => {
                self.zone(0);
                at += 1;
            }
            Some(Token::Sign(sign_found @ ('+' | '-'))) => {
                let (hours, minutes, used) = match (fixed(at + 1, 4), fixed(at + 1, 2), fixed(at + 3, 2)) {
                    (Some(both), ..) => (both / 100, both % 100, 2),
                    (_, Some(hours), Some(minutes)) if sign(at + 2, ':') => (hours, minutes, 4),
                    _ => return Err(()),
                };
                if hours > 23 || minutes > 59 {
                    return Err(());
                }
                self.zone = (Some(if *sign_found == '-' { -1 } else { 1 }), Some(hours), Some(minutes));
                at += used;
            }
            _ => {}
        }
        self.iso = at == tokens.len();
        if self.iso { Ok(at) } else { Err(()) }
    }

    /// Everything else, such as `Fri, 19 Jun 2020 01:01:30 GMT` or `6/19/2020 1:05 pm`.
    fn free(&mut self, tokens: &[Token], mut at: usize) -> Option<()> {
        let mut numbers = !self.day.is_empty();
        let is = |at: usize, sign: char| tokens.get(at) == Some(&Token::Sign(sign));
        while let Some(token) = tokens.get(at) {
            at += 1;
            match *token {
                Token::Number(value, _) => {
                    numbers = true;
                    if is(at, ':') {
                        let double = is(at + 1, ':');
                        if double && !self.time.is_empty() || self.time.len() >= 4 {
                            return None;
                        }
                        self.time.push(value);
                        at += 1;
                        if double {
                            self.time.push(0);
                            at += 1;
                        } else if is(at, '.') {
                            at += 1;
                        }
                    } else if is(at, '.') && self.expects(value) {
                        let Some(Token::Number(fraction, digits)) = tokens.get(at + 1) else { return None };
                        self.time.push(value);
                        self.time.push(thousandths(*fraction, *digits));
                        self.finish();
                        at += 2;
                    } else if self.zone.1.is_some() && self.zone.2.is_none() && (0..60).contains(&value) {
                        self.zone.2 = Some(value);
                        at += usize::from(is(at, '.'));
                    } else if self.expects(value) {
                        self.time.push(value);
                        self.finish();
                        if !matches!(tokens.get(at), None | Some(Token::Space | Token::Zone(0) | Token::Sign('+' | '-'))) {
                            return None;
                        }
                    } else {
                        if self.day.len() >= 3 {
                            return None;
                        }
                        self.day.push(value);
                        // A dot was read above already.
                        at += usize::from(is(at, '.') || is(at, '-'));
                    }
                }
                Token::Half(hours) if !self.time.is_empty() => self.half = Some(hours),
                Token::Month(month) => {
                    self.month = Some(month);
                    at += usize::from(is(at, '-'));
                }
                Token::Zone(hours) if numbers => self.zone(hours),
                Token::Half(_) | Token::Zone(_) | Token::Between | Token::Word => {
                    if numbers || matches!(tokens.get(at), Some(Token::Number(..))) {
                        return None;
                    }
                }
                Token::Sign(sign @ ('+' | '-')) if (self.zone.1, self.zone.2) == (Some(0), Some(0)) || !self.time.is_empty() => {
                    self.zone.0 = Some(if sign == '-' { -1 } else { 1 });
                    numbers = true;
                    let (value, digits) = match tokens.get(at) {
                        Some(Token::Number(value, digits)) => {
                            at += 1;
                            (*value, *digits)
                        }
                        _ => (0, 0),
                    };
                    (self.zone.1, self.zone.2) = match digits {
                        _ if is(at, ':') => (Some(value), None),
                        1 | 2 => (Some(value), Some(0)),
                        3 | 4 => (Some(value / 100), Some(value % 100)),
                        _ => return None,
                    };
                }
                Token::Sign('+' | '-' | ')') if numbers => return None,
                Token::Space | Token::Sign(_) => {}
            }
        }
        Some(())
    }

    fn date(&self) -> Option<(i64, i64, i64)> {
        if self.day.is_empty() {
            return None;
        }
        let part = |at: usize| self.day.get(at).copied().unwrap_or(1);
        let is_day = |value: i64| (1..=31).contains(&value);
        let (mut year, month, day) = match self.month {
            Some(month) if is_day(part(0)) => (part(1), month, part(0)),
            Some(month) => (part(0), month, part(1)),
            None if self.iso || !is_day(part(0)) => (part(0), part(1), part(2)),
            None => (part(2), part(0), part(1)),
        };
        if !self.iso {
            year += match year {
                0..=49 => 2000,
                50..=99 => 1900,
                _ => 0,
            };
        }
        ((1..=12).contains(&month) && is_day(day)).then_some((year, month, day))
    }

    fn clock(&self) -> Option<[i64; 4]> {
        let part = |at: usize| self.time.get(at).copied().unwrap_or(0);
        let (mut hour, rest) = (part(0), [part(1), part(2), part(3)]);
        if let Some(half) = self.half {
            if hour > 12 {
                return None;
            }
            hour = hour % 12 + half;
        }
        let fits = hour < 24 && rest[0] < 60 && rest[1] < 60 && rest[2] < 1000 || hour == 24 && rest == [0; 3];
        fits.then_some([hour, rest[0], rest[1], rest[2]])
    }

    /// Milliseconds since 1970. `here` is used when the text names no time zone.
    fn moment(&self, here: &impl TimeZone) -> Option<f64> {
        let ((year, month, day), clock) = (self.date()?, self.clock()?);
        // The 31st of a shorter month runs over into the next one.
        let first = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, u32::try_from(month).ok()?, 1)?.and_hms_opt(0, 0, 0)?;
        let [hour, minute, second, thousandth] = clock;
        let time = chrono::Duration::try_milliseconds((((day - 1) * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + thousandth)?;
        let naive = first.checked_add_signed(time)?;
        let ms = match self.zone {
            (Some(sign), hours, minutes) => {
                let offset = sign * (hours.unwrap_or(0) * 60 + minutes.unwrap_or(0)) * 60_000;
                naive.and_utc().timestamp_millis().checked_sub(offset)?
            }
            _ => match here.from_local_datetime(&naive).earliest() {
                Some(at) => at.timestamp_millis(),
                // An hour that a clock change leaves out: take the offset from before it.
                None => {
                    let before = naive.checked_sub_signed(chrono::Duration::hours(3))?;
                    here.from_local_datetime(&before).earliest()?.timestamp_millis() + 3 * 3_600_000
                }
            },
        };
        let ms = ms as f64;
        (ms.abs() <= LIMIT).then_some(ms)
    }
}

/// Like `Date.parse`.
fn read(text: &str, here: &impl TimeZone) -> Option<f64> {
    let tokens = tokens(text);
    let mut parts = Parts::default();
    let at = parts.iso(&tokens).ok()?;
    if !parts.iso {
        parts.free(&tokens, at)?;
    }
    parts.moment(here)
}

fn stamp(text: &str, here: &impl TimeZone) -> Script {
    let ms = read(text, here).ok_or("This is no date that can be read")?;
    Ok(js_number(ms / 1000.0).into())
}

fn utc(text: &str, here: &impl TimeZone) -> Script {
    let wrong = "This is neither a date nor a time stamp";
    // A number that is no date counts as seconds since 1970.
    let ms = read(text, here).or_else(|| number(trimmed(text)).map(|seconds| (seconds * 1000.0).trunc())).filter(|ms| ms.abs() <= LIMIT).ok_or(wrong)?;
    let at: DateTime<Utc> = DateTime::from_timestamp_millis(ms as i64).ok_or(wrong)?;
    let sign = if at.year() < 0 { "-" } else { "" };
    Ok(format!("{} {sign}{:04} {}", at.format("%a, %d %b"), at.year().unsigned_abs(), at.format("%H:%M:%S GMT")).into())
}

pub fn date_to_stamp(text: &str) -> Script {
    stamp(text, &Local)
}

pub fn date_to_utc(text: &str) -> Script {
    utc(text, &Local)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected values come from Node with the time zone set to UTC.
    #[test]
    fn dates_are_those_of_the_original() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../tests/dates.json")).unwrap();
        assert!(cases.len() > 60);
        let mut wrong = vec![];
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let shown = |result: Script| serde_json::json!(result.ok().and_then(|output| output.text));
            if shown(stamp(text, &Utc)) != case["stamp"] || shown(utc(text, &Utc)) != case["utc"] {
                wrong.push(format!("{text:.20} | {} {} | {} {}", case["stamp"], case["utc"], shown(stamp(text, &Utc)), shown(utc(text, &Utc))));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn dates_without_a_zone_mean_the_time_here() {
        let here = chrono::FixedOffset::east_opt(5 * 3600).unwrap();
        assert_eq!(read("2020-06-19T05:00", &here), read("2020-06-19", &here));
        assert_eq!(read("19 Jun 2020 05:00", &here), read("2020-06-19", &here));
        assert_eq!(read("19 Jun 2020 05:00 UTC", &here), read("2020-06-19T05:00Z", &here));
    }
}
