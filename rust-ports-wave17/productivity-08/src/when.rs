//! Dates typed by the user, kept in files or sent by services.
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone, Utc};

/// A wall clock time of this computer. A time that a clock change skips is moved an hour on.
fn local(naive: NaiveDateTime) -> Option<DateTime<Local>> {
    let find = |time: NaiveDateTime| Local.from_local_datetime(&time).earliest();
    find(naive).or_else(|| find(naive.checked_add_signed(TimeDelta::hours(1))?))
}

/// Midnight at the start of a day.
pub fn midnight(day: NaiveDate) -> Option<DateTime<Local>> {
    local(day.and_hms_opt(0, 0, 0)?)
}

/// A moment: with an offset, or without one in the time of this computer. A day alone is midnight.
pub fn moment(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim();
    if let Ok(exact) = DateTime::parse_from_rfc3339(raw) {
        return Some(exact.with_timezone(&Local));
    }
    ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())
        .or_else(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))
        .and_then(local)
}

/// The day a date field sends: a day, or a moment that is shown as a day of this computer.
pub fn day(raw: &str) -> Option<NaiveDate> {
    moment(raw).map(|moment| moment.date_naive())
}

/// How moments are kept in files.
pub fn iso(moment: DateTime<Utc>) -> String {
    moment.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// "Mar 5, 2026".
pub fn short(day: NaiveDate) -> String {
    day.format("%b %-d, %Y").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_and_sent_dates_are_read() {
        let shown = |raw: &str| moment(raw).map(|m| m.format("%Y-%m-%d %H:%M").to_string());
        assert_eq!(shown(" 2026-03-05 14:30 ").as_deref(), Some("2026-03-05 14:30"));
        assert_eq!(shown("2026-03-05T14:30:59").as_deref(), Some("2026-03-05 14:30"));
        assert_eq!(shown("2026-01-05").as_deref(), Some("2026-01-05 00:00"));
        assert_eq!(moment("2026-03-05T14:30:00.250Z").map(|m| iso(m.with_timezone(&Utc))).as_deref(), Some("2026-03-05T14:30:00.250Z"));
        for bad in ["", "завтра", "2026-02-30", "2026-13-01 10:00", "99999999-01-01", "🎵"] {
            assert_eq!(moment(bad), None, "{bad}");
        }
        assert_eq!(day("2026-01-05").map(short).as_deref(), Some("Jan 5, 2026"));
    }
}
