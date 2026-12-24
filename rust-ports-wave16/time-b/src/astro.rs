//! Positions of the Sun and the Moon, their rising and setting, and the Moon's phase.
//!
//! The series are shortened forms of the ones in "Astronomical Algorithms" by Jean Meeus. They
//! give rise and set times to within a minute or two away from the polar regions.
use chrono::{DateTime, Duration, Utc};

const RAD: f64 = std::f64::consts::PI / 180.0;
/// Refraction and the radius of the disc put the Sun's centre here when its edge appears.
const SUN_RISE: f64 = -0.833;
const CIVIL_TWILIGHT: f64 = -6.0;
const SUN_DISTANCE_KM: f64 = 149_597_870.7;
/// The clock of the Earth's rotation runs about this many seconds behind uniform time.
const DELTA_T: f64 = 70.0;

pub const PHASES: [(&str, &str); 8] = [
    ("New Moon", "🌑"),
    ("Waxing Crescent", "🌒"),
    ("First Quarter", "🌓"),
    ("Waxing Gibbous", "🌔"),
    ("Full Moon", "🌕"),
    ("Waning Gibbous", "🌖"),
    ("Last Quarter", "🌗"),
    ("Waning Crescent", "🌘"),
];

fn sin(degrees: f64) -> f64 {
    (degrees * RAD).sin()
}

fn cos(degrees: f64) -> f64 {
    (degrees * RAD).cos()
}

/// Days since noon on 1 January 2000, in universal time.
fn days(at: DateTime<Utc>) -> f64 {
    (at.timestamp_millis() as f64 / 1000.0 - 946_728_000.0) / 86_400.0
}

fn centuries(at: DateTime<Utc>) -> f64 {
    (days(at) + DELTA_T / 86_400.0) / 36_525.0
}

/// Longitude of the Sun along the ecliptic, in degrees.
fn sun_longitude(t: f64) -> f64 {
    let mean = 280.46646 + 36000.76983 * t;
    let anomaly = 357.52911 + 35999.05029 * t;
    let centre = (1.914602 - 0.004817 * t) * sin(anomaly) + 0.019993 * sin(2.0 * anomaly) + 0.000289 * sin(3.0 * anomaly);
    mean + centre - 0.00569 - 0.00478 * sin(125.04 - 1934.136 * t)
}

/// Longitude and latitude in degrees and distance in kilometres.
fn moon(t: f64) -> (f64, f64, f64) {
    let mean = 218.3164477 + 481_267.88123421 * t;
    let d = 297.8501921 + 445_267.1114034 * t;
    let m = 357.5291092 + 35_999.0502909 * t;
    let a = 134.9633964 + 477_198.8675055 * t;
    let f = 93.272095 + 483_202.0175233 * t;
    let longitude = mean + 6.289 * sin(a) + 1.274 * sin(2.0 * d - a) + 0.658 * sin(2.0 * d) + 0.214 * sin(2.0 * a)
        - 0.185 * sin(m)
        - 0.114 * sin(2.0 * f)
        + 0.059 * sin(2.0 * d - 2.0 * a)
        + 0.057 * sin(2.0 * d - m - a)
        + 0.053 * sin(2.0 * d + a)
        + 0.046 * sin(2.0 * d - m)
        - 0.041 * sin(m - a)
        - 0.035 * sin(d)
        - 0.030 * sin(m + a);
    let latitude = 5.128 * sin(f) + 0.281 * sin(a + f) + 0.278 * sin(a - f) + 0.173 * sin(2.0 * d - f)
        + 0.055 * sin(2.0 * d - a + f)
        + 0.046 * sin(2.0 * d - a - f)
        + 0.033 * sin(2.0 * d + f);
    let distance = 385_001.0 - 20_905.0 * cos(a) - 3_699.0 * cos(2.0 * d - a) - 2_956.0 * cos(2.0 * d)
        - 570.0 * cos(2.0 * a)
        + 246.0 * cos(2.0 * d - 2.0 * a)
        - 205.0 * cos(2.0 * d - m)
        - 171.0 * cos(2.0 * d + a)
        - 152.0 * cos(2.0 * d - m - a);
    (longitude, latitude, distance)
}

#[derive(Clone, Copy)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
}

/// Height above the horizon in degrees, without refraction.
fn height(place: Place, at: DateTime<Utc>, longitude: f64, latitude: f64) -> f64 {
    let t = centuries(at);
    let tilt = 23.439291 - 0.0130042 * t + 0.00256 * cos(125.04 - 1934.136 * t);
    let declination = (sin(latitude) * cos(tilt) + cos(latitude) * sin(tilt) * sin(longitude)).asin();
    let ascension = (sin(longitude) * cos(tilt) - latitude.to_radians().tan() * sin(tilt)).atan2(cos(longitude));
    let sidereal = (280.46061837 + 360.98564736629 * days(at) + place.longitude) * RAD;
    let (north, hour) = (place.latitude * RAD, sidereal - ascension);
    (north.sin() * declination.sin() + north.cos() * declination.cos() * hour.cos()).asin() / RAD
}

fn sun_height(place: Place, at: DateTime<Utc>) -> f64 {
    height(place, at, sun_longitude(centuries(at)), 0.0)
}

/// Height of the Moon's centre above the point where its upper edge touches the horizon.
fn moon_height(place: Place, at: DateTime<Utc>) -> f64 {
    let (longitude, latitude, distance) = moon(centuries(at));
    let parallax = (6378.14 / distance).asin() / RAD;
    height(place, at, longitude, latitude) - (0.7275 * parallax - 0.5667)
}

/// When something happens in a period, or whether it is above or below all the time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Passage {
    pub rise: Option<DateTime<Utc>>,
    pub set: Option<DateTime<Utc>>,
    /// Time spent above.
    pub above: Duration,
}

/// Follows a height through the period and finds where it passes zero.
fn passage(from: DateTime<Utc>, to: DateTime<Utc>, height: impl Fn(DateTime<Utc>) -> f64) -> Passage {
    let step = Duration::minutes(10);
    let mut found = Passage::default();
    let (mut start, mut before) = (from, height(from));
    while start < to {
        let end = (start + step).min(to);
        let after = height(end);
        if (before >= 0.0) == (after >= 0.0) {
            if before >= 0.0 {
                found.above += end - start;
            }
        } else {
            let (mut low, mut high) = (start, end);
            while high - low > Duration::seconds(1) {
                let middle = low + (high - low) / 2;
                if (height(middle) >= 0.0) == (before >= 0.0) {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            if before < 0.0 {
                found.rise = found.rise.or(Some(high));
                found.above += end - high;
            } else {
                found.set = found.set.or(Some(high));
                found.above += high - start;
            }
        }
        (start, before) = (end, after);
    }
    found
}

/// The moment in the period when `height` is greatest.
fn summit(from: DateTime<Utc>, to: DateTime<Utc>, height: impl Fn(DateTime<Utc>) -> f64) -> DateTime<Utc> {
    let (mut from, mut to) = (from, to);
    for step in [Duration::minutes(10), Duration::seconds(20), Duration::seconds(1)] {
        let (mut best, mut at) = (from, from);
        let mut most = f64::MIN;
        while at <= to {
            let now = height(at);
            if now > most {
                (most, best) = (now, at);
            }
            at += step;
        }
        (from, to) = ((best - step).max(from), (best + step).min(to));
    }
    from + (to - from) / 2
}

pub struct Day {
    pub sun: Passage,
    pub twilight: Passage,
    pub moon: Passage,
    pub noon: DateTime<Utc>,
    pub midnight: DateTime<Utc>,
}

/// Everything about one local day, given as the moments it starts and ends.
pub fn day(place: Place, from: DateTime<Utc>, to: DateTime<Utc>) -> Day {
    let sun = |at| sun_height(place, at);
    let noon = summit(from, to, sun);
    // The lowest point is half a day away from noon, on the side that belongs to this day.
    let half = Duration::hours(12);
    let opposite = if noon + half < to { noon + half } else { noon - half };
    let around = Duration::minutes(30);
    Day {
        sun: passage(from, to, |at| sun(at) - SUN_RISE),
        twilight: passage(from, to, |at| sun(at) - CIVIL_TWILIGHT),
        moon: passage(from, to, |at| moon_height(place, at)),
        noon,
        midnight: summit(opposite - around, opposite + around, |at| -sun(at)),
    }
}

/// How far the Moon is ahead of the Sun, from 0 to 360 degrees. 180 is a full moon.
pub fn elongation(at: DateTime<Utc>) -> f64 {
    let t = centuries(at);
    (moon(t).0 - sun_longitude(t)).rem_euclid(360.0)
}

/// Index into `PHASES`. The four main phases each last an eighth of the month.
pub fn phase(at: DateTime<Utc>) -> usize {
    ((elongation(at) / 45.0 + 0.5) as usize) % 8
}

/// The lit part of the visible disc, from 0 to 1.
pub fn illumination(at: DateTime<Utc>) -> f64 {
    let t = centuries(at);
    let (longitude, latitude, distance) = moon(t);
    let apart = (cos(latitude) * cos(longitude - sun_longitude(t))).clamp(-1.0, 1.0).acos();
    let angle = (SUN_DISTANCE_KM * apart.sin()).atan2(distance - SUN_DISTANCE_KM * apart.cos());
    (1.0 + angle.cos()) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn at(latitude: f64, longitude: f64, midnight: &str) -> Day {
        let from = utc(midnight);
        day(Place { latitude, longitude }, from, from + Duration::days(1))
    }

    fn near(found: Option<DateTime<Utc>>, expected: &str) {
        let expected = utc(expected);
        let found = found.unwrap_or_else(|| panic!("nothing found near {expected}"));
        assert!((found - expected).num_seconds().abs() <= 120, "{found} instead of {expected}");
    }

    // The expected times are those published by the Norwegian Meteorological Institute.
    #[test]
    fn london_in_winter() {
        let day = at(51.5074, -0.1278, "2026-12-24T00:00:00Z");
        near(day.sun.rise, "2026-12-24T08:05:00Z");
        near(day.sun.set, "2026-12-24T15:55:00Z");
        near(day.moon.rise, "2026-12-24T16:08:00Z");
        near(day.moon.set, "2026-12-24T08:56:00Z");
        near(Some(day.noon), "2026-12-24T12:00:00Z");
        assert_eq!(day.sun.above.num_hours(), 7);
        assert!(day.twilight.rise < day.sun.rise && day.twilight.set > day.sun.set);
    }

    #[test]
    fn almaty_in_summer() {
        let day = at(43.25, 76.95, "2026-06-15T00:00:00+05:00");
        near(day.sun.rise, "2026-06-15T04:11:00+05:00");
        near(day.sun.set, "2026-06-15T19:33:00+05:00");
        near(day.moon.rise, "2026-06-15T03:42:00+05:00");
        near(day.moon.set, "2026-06-15T20:23:00+05:00");
        near(Some(day.noon), "2026-06-15T11:52:00+05:00");
        near(Some(day.midnight), "2026-06-15T23:52:00+05:00");
    }

    #[test]
    fn sydney_in_autumn() {
        let day = at(-33.87, 151.21, "2026-03-10T00:00:00+11:00");
        near(day.sun.rise, "2026-03-10T06:50:00+11:00");
        near(day.sun.set, "2026-03-10T19:20:00+11:00");
        near(day.moon.rise, "2026-03-10T22:52:00+11:00");
        near(day.moon.set, "2026-03-10T13:10:00+11:00");
    }

    #[test]
    fn the_sun_can_stay_up_or_down_all_day() {
        let summer = at(69.65, 18.96, "2026-06-20T00:00:00+02:00");
        assert_eq!((summer.sun.rise, summer.sun.set, summer.sun.above), (None, None, Duration::days(1)));
        near(summer.moon.rise, "2026-06-20T10:17:00+02:00");
        let winter = at(69.65, 18.96, "2026-12-20T00:00:00+01:00");
        assert_eq!((winter.sun.rise, winter.sun.set, winter.sun.above), (None, None, Duration::zero()));
        assert!(winter.twilight.rise.is_some());
    }

    #[test]
    fn phases_follow_the_elongation() {
        // The published angles were 179.13, 355.19, 65.97 and 250.16 degrees at midnight.
        for (time, angle, index) in [
            ("2026-12-24T00:00:00Z", 179.13, 4),
            ("2026-06-15T00:00:00+05:00", 355.19, 0),
            ("2026-06-20T00:00:00+02:00", 65.97, 1),
            ("2026-03-10T00:00:00+11:00", 250.16, 6),
        ] {
            let found = elongation(utc(time));
            assert!((found - angle).abs() < 0.5, "{found} instead of {angle}");
            assert_eq!(phase(utc(time)), index, "{time}");
        }
        assert!(illumination(utc("2026-12-24T01:30:00Z")) > 0.998);
        assert!(illumination(utc("2026-06-15T03:00:00Z")) < 0.01);
        let quarter = illumination(utc("2026-06-21T21:55:00Z"));
        assert!((quarter - 0.5).abs() < 0.02, "{quarter}");
    }
}
