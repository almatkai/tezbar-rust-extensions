//! One source of "now" and of the computer's time zone, so calculations take both as input
//! and tests can use fixed dates.
use chrono::{DateTime, Duration, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;

#[derive(Clone, Copy)]
pub struct Now {
    pub utc: DateTime<Utc>,
    pub zone: Tz,
}

impl Now {
    pub fn read() -> Self {
        #[cfg(feature = "fixture-network")]
        if let Some(fixed) = fixed() {
            return fixed;
        }
        Self { utc: Utc::now(), zone: computer_zone() }
    }

    pub fn local(&self) -> DateTime<Tz> {
        self.utc.with_timezone(&self.zone)
    }

    pub fn today(&self) -> NaiveDate {
        self.local().date_naive()
    }

    pub fn minute(&self) -> i64 {
        self.utc.timestamp().div_euclid(60)
    }
}

/// Tests only: the file named by TEZBAR_PORT_CLOCK holds "<RFC 3339 instant> <zone>".
#[cfg(feature = "fixture-network")]
fn fixed() -> Option<Now> {
    let text = std::fs::read_to_string(std::env::var_os("TEZBAR_PORT_CLOCK")?).ok()?;
    let (instant, zone) = text.trim().split_once(' ')?;
    let utc = DateTime::parse_from_rfc3339(instant).ok()?.with_timezone(&Utc);
    Some(Now { utc, zone: zone.parse().ok()? })
}

fn computer_zone() -> Tz {
    let named = iana_time_zone::get_timezone().ok().and_then(|name| name.parse().ok());
    let system = |utc: DateTime<Utc>| chrono::Local.offset_from_utc_datetime(&utc.naive_utc()).fix().local_minus_utc();
    agreeing_zone(named, system, Utc::now())
}

/// The named zone, unless it contradicts the computer's own clock. Windows zones cover several
/// countries, and the usual name can be of one that has left: "Central Asia Standard Time"
/// (UTC+6) is reported as Asia/Almaty, which moved to UTC+5 in 2024.
fn agreeing_zone(named: Option<Tz>, system: impl Fn(DateTime<Utc>) -> i32, utc: DateTime<Utc>) -> Tz {
    let now = system(utc);
    if let Some(zone) = named.filter(|zone| offset(*zone, utc) == now) {
        return zone;
    }
    let year: Vec<_> = (0..12).map(|month| utc + Duration::days(month * 30)).map(|at| (at, system(at))).collect();
    let region = |zone: Tz| zone.name().split('/').next();
    let same = |zone: &&Tz| year.iter().all(|(at, seconds)| offset(**zone, *at) == *seconds);
    let mut alike = chrono_tz::TZ_VARIANTS.iter().filter(same).peekable();
    let first = alike.peek().map(|zone| **zone);
    alike.find(|zone| named.is_some_and(|named| region(named) == region(**zone))).copied().or(first).unwrap_or_else(|| {
        // The names under Etc/ count westwards, so the sign is reversed.
        format!("Etc/GMT{:+}", -now / 3600).parse().unwrap_or(Tz::UTC)
    })
}
/// The instant at which clocks in `zone` show `wall`. When clocks go back the first of the
/// two is used; a time skipped when clocks go forward moves forward by the skipped amount.
pub fn at(zone: Tz, wall: NaiveDateTime) -> DateTime<Tz> {
    match zone.from_local_datetime(&wall) {
        LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => time,
        LocalResult::None => {
            let before = zone.offset_from_utc_datetime(&(wall - Duration::hours(24))).fix();
            let utc = wall - Duration::seconds(i64::from(before.local_minus_utc()));
            zone.from_utc_datetime(&utc)
        }
    }
}

/// Seconds east of UTC in `zone` at that instant.
pub fn offset(zone: Tz, utc: DateTime<Utc>) -> i32 {
    zone.offset_from_utc_datetime(&utc.naive_utc()).fix().local_minus_utc()
}

pub fn show(time: DateTime<Tz>, twelve_hours: bool) -> String {
    time.format(if twelve_hours { "%-I:%M %p" } else { "%H:%M" }).to_string()
}

/// The time, with the weekday added when it is another day there than `today`.
pub fn show_with_day(time: DateTime<Tz>, today: NaiveDate, twelve_hours: bool) -> String {
    let text = show(time, twelve_hours);
    if time.date_naive() == today {
        text
    } else {
        format!("{text} {}", time.format("%a"))
    }
}

/// "3 h 30 min", "45 min" or "less than a minute".
pub fn duration(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "less than a minute".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn days_away(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        d if d > 0 => format!("in {d} days"),
        d => format!("{} days ago", d.unsigned_abs()),
    }
}

/// Like `days_away`, in months or years once days say little.
pub fn roughly_away(days: i64) -> String {
    let size = days.abs();
    let (count, unit) = match size {
        0..=45 => return days_away(days),
        46..=345 => ((size as f64 / 30.44).round() as i64, "month"),
        _ => (((size as f64 / 365.25).round() as i64).max(1), "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    if days > 0 {
        format!("in {count} {unit}{plural}")
    } else {
        format!("{count} {unit}{plural} ago")
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn now(utc: &str, zone: &str) -> Now {
        Now {
            utc: DateTime::parse_from_rfc3339(utc).unwrap().with_timezone(&Utc),
            zone: zone.parse().unwrap(),
        }
    }

    fn wall(zone: &str, text: &str) -> String {
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap();
        at(zone.parse().unwrap(), naive).to_rfc3339()
    }

    #[test]
    fn skipped_and_repeated_wall_times_have_one_instant() {
        // Berlin: 02:00 to 03:00 does not exist on 29 March 2026.
        assert_eq!(wall("Europe/Berlin", "2026-03-29 02:30"), "2026-03-29T03:30:00+02:00");
        assert_eq!(wall("Europe/Berlin", "2026-03-29 03:00"), "2026-03-29T03:00:00+02:00");
        // New York: 01:30 happens twice on 1 November 2026; the first is daylight time.
        assert_eq!(wall("America/New_York", "2026-11-01 01:30"), "2026-11-01T01:30:00-04:00");
        // Lord Howe Island moves by half an hour.
        assert_eq!(wall("Australia/Lord_Howe", "2026-10-04 02:15"), "2026-10-04T02:45:00+11:00");
        // Samoa skipped the whole of 30 December 2011 by crossing the date line.
        assert_eq!(wall("Pacific/Apia", "2011-12-30 12:00"), "2011-12-31T12:00:00+14:00");
    }

    #[test]
    fn today_follows_the_zone_across_the_year_end() {
        assert_eq!(now("2026-12-31T19:30:00Z", "Asia/Almaty").today().to_string(), "2027-01-01");
        assert_eq!(now("2027-01-01T04:30:00Z", "America/New_York").today().to_string(), "2026-12-31");
    }

    #[test]
    fn distances_read_naturally() {
        for (days, text) in [
            (0, "today"), (1, "tomorrow"), (-1, "yesterday"), (45, "in 45 days"), (-10, "10 days ago"),
            (61, "in 2 months"), (-345, "11 months ago"), (365, "in 1 year"), (-731, "2 years ago"),
        ] {
            assert_eq!(roughly_away(days), text);
        }
        assert_eq!(duration(3 * 3600 + 30 * 60), "3 h 30 min");
        assert_eq!(duration(59), "less than a minute");
        assert_eq!(duration(-5), "less than a minute");
    }

    #[test]
    fn the_computers_clock_wins_over_an_outdated_zone_name() {
        let utc = now("2026-12-31T19:30:00Z", "UTC").utc;
        let pick = |named: Option<Tz>, real: Tz| agreeing_zone(named, |at| offset(real, at), utc);
        assert_eq!(pick(Some(Tz::Asia__Almaty), Tz::Asia__Bishkek), Tz::Asia__Bishkek);
        assert_eq!(pick(Some(Tz::Asia__Almaty), Tz::Asia__Almaty), Tz::Asia__Almaty);
        // Without a name the summer time still has to match.
        let berlin = pick(None, Tz::Europe__Berlin);
        let summer = now("2027-07-01T12:00:00Z", "UTC").utc;
        assert_eq!((offset(berlin, utc), offset(berlin, summer)), (3600, 7200));
        assert_eq!(agreeing_zone(None, |_| -13 * 3600, utc), Tz::UTC);
    }

    #[test]
    fn this_computer_has_a_zone() {
        let now = Now::read();
        let system = chrono::Local::now().offset().fix().local_minus_utc();
        assert_eq!(offset(now.zone, now.utc), system);
    }
}