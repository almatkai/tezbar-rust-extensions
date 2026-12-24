//! Date tools. Text without a time zone is local time, except a bare ISO date, which is UTC
//! as in JavaScript.
use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

const UNKNOWN: &str = "This date cannot be read. Try 2001-05-22 11:22:00.";
const DAYS: &[&str] = &["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// A wall-clock time in the local zone. A time that the clocks skip moves forward.
fn local(naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    Local
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let before = naive.checked_sub_signed(Duration::hours(1))?;
            Local.from_local_datetime(&before).latest()?.checked_add_signed(Duration::hours(1))
        })
        .map(|time| time.with_timezone(&Utc))
}

fn date(text: &str) -> Option<NaiveDate> {
    ["%Y-%m-%d", "%Y/%m/%d", "%m/%d/%Y", "%B %d %Y", "%d %B %Y"]
        .iter()
        .find_map(|format| NaiveDate::parse_from_str(text, format).ok())
        .filter(|date| (1000..=9999).contains(&date.year()))
}

fn time(text: &str) -> Option<NaiveTime> {
    ["%H:%M:%S%.f", "%H:%M", "%I:%M:%S %p", "%I:%M %p"]
        .iter()
        .find_map(|format| NaiveTime::parse_from_str(text, format).ok())
}

/// Splits a trailing zone off: `Z`, `GMT`, `UTC`, `+03:00`, `GMT+0300`. `None` if it is impossible.
fn zone(text: &str) -> Option<(&str, Option<FixedOffset>)> {
    let upper = text.to_ascii_uppercase();
    for name in ["Z", "GMT", "UTC"] {
        if upper.ends_with(name) && text.contains(':') {
            return Some((text[..text.len() - name.len()].trim_end(), FixedOffset::east_opt(0)));
        }
    }
    let Some(sign) = text.rfind(['+', '-']).filter(|at| text[..*at].contains(':')) else {
        return Some((text, None));
    };
    let digits: String = text[sign + 1..].chars().filter(|c| *c != ':').collect();
    let number = match digits.len() {
        2 | 4 if digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse::<i32>().unwrap_or(i32::MAX),
        _ => return Some((text, None)),
    };
    let minutes = if digits.len() == 2 { number * 60 } else { number / 100 * 60 + number % 100 };
    let offset = FixedOffset::east_opt(if text[sign..].starts_with('-') { -minutes } else { minutes } * 60)?;
    let start = text[..sign].trim_end();
    let upper = start.to_ascii_uppercase();
    let bare = start.len() - if upper.ends_with("GMT") || upper.ends_with("UTC") { 3 } else { 0 };
    Some((start[..bare].trim_end(), Some(offset)))
}

pub fn parse(input: &str) -> Result<DateTime<Utc>, String> {
    let mut text = input.trim();
    if text.is_empty() {
        return Err("There is no date to read".into());
    }
    // "Tue May 22 2001 11:22:00 GMT+0300 (Moscow Standard Time)"
    if let Some(start) = text.find('(').filter(|_| text.ends_with(')')) {
        text = text[..start].trim_end();
    }
    if text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()) {
        return parse(&format!("{text}-01-01"));
    }
    if text.len() == 7 && text.as_bytes()[4] == b'-' {
        return parse(&format!("{text}-01"));
    }
    if let Ok(time) = DateTime::parse_from_rfc2822(text) {
        return Ok(time.with_timezone(&Utc));
    }
    let (text, offset) = zone(text).ok_or(UNKNOWN)?;
    let words: Vec<&str> = text.split_whitespace().map(|word| word.trim_end_matches(',')).filter(|w| !w.is_empty()).collect();
    let named = words.first().is_some_and(|word| {
        word.get(..3).is_some_and(|start| DAYS.contains(&start.to_ascii_lowercase().as_str()))
    });
    let text = words[usize::from(named)..].join(" ");
    let iso = text.split_once('T').filter(|(day, _)| day.len() == 10 && day.starts_with(|c: char| c.is_ascii_digit()));
    let (day, clock) = match iso {
        Some((day, clock)) => (day, clock),
        None => match text.find(':') {
            Some(colon) => {
                let start = text[..colon].rfind(' ').ok_or(UNKNOWN)?;
                (&text[..start], &text[start + 1..])
            }
            None => (text.as_str(), ""),
        },
    };
    let day = date(day).ok_or(UNKNOWN)?;
    if clock.is_empty() {
        let midnight = day.and_time(NaiveTime::MIN);
        // Only the ISO spelling means UTC.
        let utc = text == day.format("%Y-%m-%d").to_string();
        return if utc { Some(midnight.and_utc()) } else { local(midnight) }.ok_or_else(|| UNKNOWN.into());
    }
    let naive = day.and_time(time(clock).ok_or(UNKNOWN)?);
    match offset {
        Some(offset) => offset.from_local_datetime(&naive).single().map(|time| time.with_timezone(&Utc)),
        None => local(naive),
    }
    .ok_or_else(|| UNKNOWN.into())
}

/// A Unix timestamp: up to 12 digits are seconds, 13 or more are milliseconds.
pub fn instant(input: &str) -> Result<DateTime<Utc>, String> {
    let text = input.trim();
    let error = "Invalid Unix timestamp. Enter seconds or milliseconds.";
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    if ![whole, fraction].iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())) {
        return Err(error.into());
    }
    let mut millis: i64 = whole.parse().map_err(|_| "This timestamp is too large".to_owned())?;
    if whole.len() < 13 {
        let part: String = fraction.chars().chain("00".chars()).take(3).collect();
        millis = millis * 1000 + part.parse::<i64>().map_err(|_| error.to_owned())?;
    }
    DateTime::from_timestamp_millis(if text.starts_with('-') { -millis } else { millis })
        .filter(|time| (1..=9999).contains(&time.year()))
        .ok_or_else(|| "This timestamp is too large".into())
}

pub fn to_timestamp(input: &str) -> Result<String, String> {
    let millis = parse(input)?.timestamp_millis();
    let sign = if millis < 0 { "-" } else { "" };
    let (seconds, rest) = (millis.abs() / 1000, millis.abs() % 1000);
    let text = format!("{sign}{seconds}.{rest:03}");
    Ok(text.trim_end_matches('0').trim_end_matches('.').to_owned())
}

pub fn to_utc(input: &str) -> Result<String, String> {
    // Fewer digits are more likely a year or a date without dashes.
    let stamp = input.trim().trim_start_matches('-').split('.').next().is_some_and(|whole| whole.len() >= 9);
    let time = instant(input).ok().filter(|_| stamp).map_or_else(|| parse(input), Ok)?;
    Ok(time.format("%a, %d %b %Y %H:%M:%S GMT").to_string())
}

pub fn from_timestamp(input: &str) -> Result<String, String> {
    Ok(instant(input)?.with_timezone(&Local).format("%a %b %d %Y %H:%M:%S GMT%z").to_string())
}

pub fn to_seconds(input: &str) -> Result<String, String> {
    let parts: Vec<&str> = input.trim().split(':').map(str::trim).collect();
    let mut total = 0.0;
    for (part, scale) in parts.iter().zip([3600.0, 60.0, 1.0]) {
        let valid = part.len() <= 12 && part.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        let number: f64 = if part.is_empty() { 0.0 } else { part.parse().unwrap_or(f64::NAN) };
        if !valid || !number.is_finite() {
            return Err("Invalid time. Enter hh:mm:ss.".into());
        }
        total += number * scale;
    }
    if parts.len() > 3 || parts.iter().all(|part| part.is_empty()) {
        return Err("Invalid time. Enter hh:mm:ss.".into());
    }
    Ok(format!("{}", (total * 1000.0).round() / 1000.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_to_timestamp_reads_common_spellings() {
        for text in [
            "2001-05-22T11:22:00Z", "2001-05-22 14:22:00+03:00", "2001-05-22T11:22+00", "Tue, 22 May 2001 11:22:00 GMT",
            "Tue May 22 2001 14:22:00 GMT+0300 (Moscow Standard Time)", "May 22, 2001 11:22 AM UTC",
        ] {
            assert_eq!(to_timestamp(text), Ok("990530520".to_owned()), "{text}");
        }
        assert_eq!(to_timestamp("2001-05-22").unwrap(), "990489600");
        assert_eq!(to_timestamp("2001-05").unwrap(), "988675200");
        assert_eq!(to_timestamp("2001").unwrap(), "978307200");
        assert_eq!(to_timestamp("1970-01-01T00:00:00Z").unwrap(), "0");
        assert_eq!(to_timestamp("1969-12-31T23:59:58.500Z").unwrap(), "-1.5");
        let local = local(NaiveDate::from_ymd_opt(2001, 5, 22).unwrap().and_hms_opt(11, 22, 0).unwrap()).unwrap().timestamp().to_string();
        for text in ["2001-05-22 11:22:00", "2001-05-22T11:22", "05/22/2001 11:22", "22 May 2001 11:22:00", "Tuesday, May 22, 2001 11:22 AM"] {
            assert_eq!(to_timestamp(text), Ok(local.clone()), "{text}");
        }
    }

    #[test]
    fn bad_dates_are_reported() {
        for bad in ["", "tomorrow", "20010522", "2001-13-01", "2001-02-30", "5/22/01", "2001-05-22 25:00", "2001-05-22 11:22 +9999", "дата", "👋: 1", "12:30", "2001-05-22 11:22:00 +"] {
            assert!(to_timestamp(bad).is_err() && to_utc(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn date_to_utc_also_takes_timestamps() {
        assert_eq!(to_utc("2001-05-22T14:22:00+03:00").unwrap(), "Tue, 22 May 2001 11:22:00 GMT");
        assert_eq!(to_utc("1702400391000").unwrap(), "Tue, 12 Dec 2023 16:59:51 GMT");
    }

    #[test]
    fn timestamp_to_date_tells_seconds_from_milliseconds() {
        let seconds = from_timestamp(" 1702400391 ").unwrap();
        assert_eq!(seconds, from_timestamp("1702400391000").unwrap());
        assert_eq!(to_timestamp(&seconds).unwrap(), "1702400391");
        assert_eq!(to_timestamp(&from_timestamp("-1").unwrap()).unwrap(), "-1");
        for bad in ["", "abc", "1e9", "1.", "-", "9999999999999999999999", "9999999999999999", "١٢"] {
            assert!(from_timestamp(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn time_to_seconds_counts_from_the_left() {
        assert_eq!(to_seconds("11:22:00").unwrap(), "40920");
        assert_eq!(to_seconds("1:30").unwrap(), "5400");
        assert_eq!(to_seconds("::5.25").unwrap(), "5.25");
        for bad in ["", "::", "1:2:3:4", "a:b", "-1:00", "1..2", "nan", "1e3"] {
            assert!(to_seconds(bad).is_err(), "{bad}");
        }
    }
}
