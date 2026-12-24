//! One source of "now" and of the computer's time zone, so calculations take both as input
//! and tests can use fixed dates.
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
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

/// What was typed into a date field, as wall clock time in `zone`, and whether it had a time.
/// Accepts `2026-03-05`, `2026-03-05 14:30` and full timestamps.
pub fn typed(raw: &str, zone: Tz) -> Option<(NaiveDateTime, bool)> {
    // Years outside this range are typing mistakes, and arithmetic on them can overflow.
    let sensible = |at: &NaiveDateTime| (1900..=2200).contains(&at.year());
    let raw = raw.trim();
    if let Ok(instant) = DateTime::parse_from_rfc3339(raw) {
        let at = instant.with_timezone(&zone).naive_local();
        return Some(at).filter(sensible).map(|at| (at, true));
    }
    let with_time = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok());
    if let Some(at) = with_time {
        return Some(at).filter(sensible).map(|at| (at, true));
    }
    let day = NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
    day.and_hms_opt(0, 0, 0).filter(sensible).map(|at| (at, false))
}

/// How a date field shows a time.
pub fn field(at: NaiveDateTime) -> String {
    at.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(utc: &str, zone: &str) -> Now {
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
    fn typed_dates_accept_the_usual_forms() {
        let zone: Tz = "Asia/Tokyo".parse().unwrap();
        let shown = |raw: &str| typed(raw, zone).map(|(at, time)| (field(at), time));
        assert_eq!(shown(" 2026-03-05 14:30 "), Some(("2026-03-05 14:30".into(), true)));
        assert_eq!(shown("2026-03-05T14:30"), Some(("2026-03-05 14:30".into(), true)));
        assert_eq!(shown("2026-03-05T05:30:00Z"), Some(("2026-03-05 14:30".into(), true)));
        assert_eq!(shown("2026-03-05"), Some(("2026-03-05 00:00".into(), false)));
        for bad in ["", "tomorrow", "2026-13-01", "05.03.2026", "🎉", "0001-01-01", "9999-01-01 10:00"] {
            assert_eq!(shown(bad), None, "{bad}");
        }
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
