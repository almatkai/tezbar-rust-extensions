//! Wall clocks of this computer, and dates typed by hand.
use chrono::{DateTime, Days, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

/// The IANA name of the time zone.
pub fn zone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into())
}

pub fn at(moment: DateTime<Utc>) -> NaiveDateTime {
    moment.with_timezone(&Local).naive_local()
}

pub fn now() -> NaiveDateTime {
    at(Utc::now())
}

/// The moment a wall clock shows `clock`. A time skipped by a clock change moves an hour on.
pub fn moment(clock: NaiveDateTime) -> DateTime<Utc> {
    let find = |clock: &NaiveDateTime| Local.from_local_datetime(clock).earliest().map(|t| t.with_timezone(&Utc));
    find(&clock).or_else(|| find(&(clock + Duration::hours(1)))).unwrap_or_else(|| clock.and_utc())
}

/// `2026-05-24T09:30:00.000Z`
pub fn iso(moment: DateTime<Utc>) -> String {
    moment.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A moment written with `Z`, `+08:00` or `+0800`.
pub fn parse_moment(raw: &str) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    DateTime::parse_from_rfc3339(raw)
        .or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

pub fn midnight(day: NaiveDate) -> NaiveDateTime {
    day.and_time(NaiveTime::MIN)
}

/// `day` moved by some days; the day itself at the end of the calendar.
pub fn plus(day: NaiveDate, days: i64) -> NaiveDate {
    let step = Days::new(days.unsigned_abs());
    if days < 0 { day.checked_sub_days(step) } else { day.checked_add_days(step) }.unwrap_or(day)
}

/// What a date field accepts: `2026-05-24`, `2026-05-24 09:30`, a full time stamp, `today`,
/// `tomorrow`, `yesterday` or `+3` (days from now).
pub fn typed_day(raw: &str) -> Option<(NaiveDate, Option<NaiveTime>)> {
    let raw = raw.trim();
    if let Some(moment) = parse_moment(raw) {
        let clock = at(moment);
        return Some((clock.date(), Some(clock.time())));
    }
    let (day, clock) = match raw.split_once([' ', 'T']) {
        Some((day, clock)) => {
            let clock = clock.trim();
            let clock = NaiveTime::parse_from_str(clock, "%H:%M").or_else(|_| NaiveTime::parse_from_str(clock, "%H:%M:%S%.f"));
            (day, Some(clock.ok()?))
        }
        None => (raw, None),
    };
    let today = now().date();
    let day = match day.to_lowercase().as_str() {
        "today" => today,
        "tomorrow" => plus(today, 1),
        "yesterday" => plus(today, -1),
        day => match day.strip_prefix('+') {
            Some(days) => plus(today, days.parse::<u16>().ok()?.into()),
            None => NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().filter(|d| (1970..=9999).contains(&chrono::Datelike::year(d)))?,
        },
    };
    Some((day, clock))
}

/// `Today`, `Tomorrow`, `Yesterday` or a date.
pub fn day_title(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ if day.format("%Y").to_string() == today.format("%Y").to_string() => day.format("%A, %b %-d").to_string(),
        _ => day.format("%A, %b %-d, %Y").to_string(),
    }
}

/// How long ago: `just now`, `5m ago`, `3h ago`, `2d ago`, then a date.
pub fn ago(raw: &str) -> String {
    let Some(moment) = parse_moment(raw) else { return String::new() };
    let minutes = (Utc::now() - moment).num_minutes();
    match minutes {
        ..=0 => "just now".into(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        1440..=43199 => format!("{}d ago", minutes / 1440),
        _ => at(moment).format("%b %-d, %Y").to_string(),
    }
}

/// What a date field shows for a saved moment: midnight is only a date.
pub fn field_date(raw: &str) -> String {
    let Some(clock) = parse_moment(raw).map(at) else { return String::new() };
    clock.format(if clock == midnight(clock.date()) { "%Y-%m-%d" } else { "%Y-%m-%d %H:%M" }).to_string()
}

/// The moment typed into a date field: `null` for an empty one, `None` for one that makes no sense.
pub fn typed_date(raw: &str) -> Option<serde_json::Value> {
    if raw.is_empty() {
        return Some(serde_json::Value::Null);
    }
    let (day, clock) = typed_day(raw)?;
    Some(iso(moment(day.and_time(clock.unwrap_or_default()))).into())
}

pub const DAY_HINT: &str = "YYYY-MM-DD, YYYY-MM-DD HH:MM, today, tomorrow or +3";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_named() {
        let day = |raw: &str| NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap();
        let today = day("2026-05-24");
        assert_eq!(day_title(today, today), "Today");
        assert_eq!(day_title(day("2026-05-23"), today), "Yesterday");
        assert_eq!(day_title(day("2026-05-30"), today), "Saturday, May 30");
        assert_eq!(day_title(day("2027-01-01"), today), "Friday, Jan 1, 2027");
        assert_eq!(ago(&iso(Utc::now() - Duration::hours(5))), "5h ago");
        assert_eq!(ago("нет"), "");
    }

    #[test]
    fn a_date_field_can_be_read_back() {
        let raw = typed_date("2026-05-24 09:30").unwrap();
        assert_eq!(field_date(raw.as_str().unwrap()), "2026-05-24 09:30");
        assert_eq!(field_date(typed_date("2026-05-24").unwrap().as_str().unwrap()), "2026-05-24");
        assert_eq!(typed_date(""), Some(serde_json::Value::Null));
        assert_eq!(typed_date("нет"), None);
    }

    #[test]
    fn typed_dates() {
        let day = NaiveDate::from_ymd_opt(2026, 5, 24).unwrap();
        assert_eq!(typed_day("2026-05-24"), Some((day, None)));
        assert_eq!(typed_day(" 2026-05-24 9:30 "), Some((day, NaiveTime::from_hms_opt(9, 30, 0))));
        let clock = day.and_hms_opt(9, 30, 0).unwrap();
        assert_eq!(typed_day(&iso(moment(clock))), Some((day, Some(clock.time()))));
        assert_eq!(typed_day("+3").unwrap().0, plus(now().date(), 3));
        for bad in ["", "2026-02-30", "завтра", "+x", "2026-05-24 25:00", "\u{1F600}", "99999-01-01"] {
            assert_eq!(typed_day(bad), None, "{bad}");
        }
        assert!(parse_moment("2026-05-24T09:30:00.000+0000").is_some());
    }
}
