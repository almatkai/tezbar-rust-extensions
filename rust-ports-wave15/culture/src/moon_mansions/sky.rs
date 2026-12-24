//! Where the Moon, the Sun and the planets are, seen from the Earth, and what old calendars make
//! of it. Good to about a degree for the Moon and better for the rest.
use super::tables::{
    Orbit, ANIMALS, EARTH, ELEMENTS, HIJRI_MONTHS, LODGES, MASAS, PLANETS, SIGNS, TITHIS, VARAS,
};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeDelta, Utc};

/// Days in a round of the Moon's phases.
const SYNODIC: f64 = 29.53058867;

/// An angle of the circle, 0 to 360.
fn turn(degrees: f64) -> f64 {
    degrees.rem_euclid(360.0)
}

/// The shortest way between two directions, -180 to 180.
fn apart(degrees: f64) -> f64 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

fn sin(degrees: f64) -> f64 {
    degrees.to_radians().sin()
}

fn cos(degrees: f64) -> f64 {
    degrees.to_radians().cos()
}

/// Which of `parts` equal parts of the circle an angle is in.
pub fn part(degrees: f64, parts: usize) -> usize {
    ((turn(degrees) / 360.0 * parts as f64) as usize).min(parts - 1)
}

/// Days since noon of 1 January 2000.
pub fn day(time: DateTime<Utc>) -> f64 {
    time.timestamp() as f64 / 86_400.0 + 2_440_587.5 - 2_451_545.0
}

/// The largest terms of the Moon's longitude (Meeus, chapter 47).
pub fn moon(day: f64) -> f64 {
    let mean = 218.316 + 13.176396 * day;
    let m = 134.963 + 13.064993 * day;
    let f = 93.272 + 13.22935 * day;
    let d = 297.85 + 12.190749 * day;
    let s = 357.529 + 0.9856 * day;
    let terms = [
        (6.289, m),
        (1.274, 2.0 * d - m),
        (0.658, 2.0 * d),
        (0.214, 2.0 * m),
        (-0.186, s),
        (-0.114, 2.0 * f),
        (0.059, 2.0 * d - 2.0 * m),
        (0.057, 2.0 * d - s - m),
    ];
    turn(mean + terms.iter().map(|(size, angle)| size * sin(turn(*angle))).sum::<f64>())
}

/// Meeus, chapter 25.
pub fn sun(day: f64) -> f64 {
    let t = day / 36_525.0;
    let m = turn(357.52911 + 35999.05029 * t - 0.0001537 * t * t);
    let center = (1.914602 - 0.004817 * t - 0.000014 * t * t) * sin(m)
        + (0.019993 - 0.000101 * t) * sin(2.0 * m)
        + 0.000289 * sin(3.0 * m);
    turn(280.46646 + 36000.76983 * t + center)
}

/// Position in the plane of the Earth's orbit, seen from the Sun.
fn around_sun(orbit: &Orbit, day: f64) -> (f64, f64) {
    let t = day / 36_525.0;
    let mut now = orbit.at;
    now.iter_mut().zip(orbit.change).for_each(|(value, change)| *value += change * t);
    let [a, e, tilt, longitude, perihelion, node] = now;
    let mean = turn(longitude - perihelion).to_radians();
    let mut anomaly = mean + e * mean.sin();
    for _ in 0..12 {
        anomaly -= (anomaly - e * anomaly.sin() - mean) / (1.0 - e * anomaly.cos());
    }
    let (x, y) = (a * (anomaly.cos() - e), a * (1.0 - e * e).sqrt() * anomaly.sin());
    let w = perihelion - node;
    (
        (cos(w) * cos(node) - sin(w) * sin(node) * cos(tilt)) * x
            - (sin(w) * cos(node) + cos(w) * sin(node) * cos(tilt)) * y,
        (cos(w) * sin(node) + sin(w) * cos(node) * cos(tilt)) * x
            - (sin(w) * sin(node) - cos(w) * cos(node) * cos(tilt)) * y,
    )
}

fn planet(orbit: &Orbit, day: f64) -> f64 {
    let ((ex, ey), (x, y)) = (around_sun(&EARTH, day), around_sun(orbit, day));
    turn((y - ey).atan2(x - ex).to_degrees())
}

/// How far the sidereal zodiac has moved from the tropical one (Lahiri).
pub fn ayanamsa(day: f64) -> f64 {
    let t = day / 36_525.0;
    23.85337 + (5028.796195 * t + 1.1054348 * t * t) / 3600.0
}

/// "12°05'" within the sign.
pub fn degrees(longitude: f64) -> String {
    let minutes = (turn(longitude) % 30.0 * 60.0) as u32;
    format!("{}°{:02}'", minutes / 60, minutes % 60)
}

/// "Taurus 12°05'"
pub fn place(longitude: f64) -> String {
    format!("{} {}", SIGNS[part(longitude, 12)].0, degrees(longitude))
}

pub struct Body {
    pub name: &'static str,
    pub symbol: &'static str,
    pub longitude: f64,
    pub retrograde: bool,
}

pub fn bodies(day: f64) -> Vec<Body> {
    let body = |name, symbol, longitude| Body { name, symbol, longitude, retrograde: false };
    let mut found = vec![body("Sun", "☀️", sun(day)), body("Moon", "🌙", moon(day))];
    for (name, symbol, orbit) in &PLANETS {
        let longitude = planet(orbit, day);
        let retrograde = apart(planet(orbit, day + 1.0) - longitude) < 0.0;
        found.push(Body { name, symbol, longitude, retrograde });
    }
    found
}

/// Name, symbol and whether the lit part grows. `angle` is from the Sun to the Moon.
pub fn phase(angle: f64) -> (&'static str, &'static str, bool) {
    const PHASES: [(&str, &str); 8] = [
        ("New Moon", "🌑"),
        ("Waxing Crescent", "🌒"),
        ("First Quarter", "🌓"),
        ("Waxing Gibbous", "🌔"),
        ("Full Moon", "🌕"),
        ("Waning Gibbous", "🌖"),
        ("Last Quarter", "🌗"),
        ("Waning Crescent", "🌘"),
    ];
    let (name, symbol) = PHASES[part(angle + 22.5, 8)];
    (name, symbol, turn(angle) < 180.0)
}

/// Percent of the disc that is lit.
pub fn lit(angle: f64) -> f64 {
    (1.0 - cos(angle)) / 2.0 * 100.0
}

/// Days since the new moon.
pub fn age(angle: f64) -> f64 {
    turn(angle) / 360.0 * SYNODIC
}

/// What the Moon does before it leaves its sign.
#[derive(Debug, PartialEq)]
pub enum Course {
    /// It completes an aspect: its name and the hours until then.
    Aspect(String, f64),
    /// It is void of course for this many hours.
    Void(f64),
}

/// Scans forward for the first exact conjunction, sextile, square, trine or opposition with a
/// classical planet. The Moon overtakes all of them, so an aspect is exact where the distance
/// from it changes from negative to positive.
pub fn course(start: f64) -> Course {
    const ASPECTS: [(f64, &str); 8] = [
        (0.0, "conjunction"),
        (60.0, "sextile"),
        (90.0, "square"),
        (120.0, "trine"),
        (180.0, "opposition"),
        (240.0, "trine"),
        (270.0, "square"),
        (300.0, "sextile"),
    ];
    const STEP: f64 = 1.0 / 144.0;
    let sign = part(moon(start), 12);
    let end = 30.0 * (sign as f64 + 1.0);
    let distances = |day: f64| {
        let moon = moon(day);
        let others = PLANETS.iter().map(|(_, _, orbit)| planet(orbit, day));
        let mut all = vec![apart(moon - end)];
        for other in std::iter::once(sun(day)).chain(others) {
            all.extend(ASPECTS.iter().map(|(angle, _)| apart(moon - other - angle)));
        }
        all
    };
    let mut before = distances(start);
    // The Moon stays less than three days in a sign.
    for step in 1..=4 * 144 {
        let after = distances(start + f64::from(step) * STEP);
        let crossed = before.iter().zip(&after).enumerate().filter(|(_, (a, b))| **a < 0.0 && **b >= 0.0 && *b - *a < 90.0);
        let first = crossed
            .map(|(index, (a, b))| (index, (f64::from(step - 1) + a / (a - b)) * STEP * 24.0))
            .min_by(|(_, a), (_, b)| a.total_cmp(b));
        if let Some((index, hours)) = first {
            if index == 0 {
                return Course::Void(hours);
            }
            let (_, aspect) = ASPECTS[(index - 1) % ASPECTS.len()];
            let other = match (index - 1) / ASPECTS.len() {
                0 => "Sun",
                n => PLANETS[n - 1].0,
            };
            return Course::Aspect(format!("{aspect} {other}"), hours);
        }
        before = after;
    }
    Course::Void(0.0)
}

/// The Chinese lodge of a longitude: the lodges have unequal traditional widths.
pub fn lodge(longitude: f64) -> usize {
    let total: u32 = LODGES.iter().map(|lodge| lodge.2).sum();
    let wanted = turn(longitude) / 360.0 * f64::from(total);
    let mut passed = 0;
    let found = LODGES.iter().position(|lodge| {
        passed += lodge.2;
        wanted < f64::from(passed)
    });
    found.unwrap_or(LODGES.len() - 1)
}

/// "4 Rajab 1448" in the tabular Islamic calendar, which can differ from the sighted one by a day.
pub fn hijri(date: NaiveDate) -> String {
    let days = i64::from(date.num_days_from_ce()) + 1_721_425 - 1_948_440 + 10_632;
    let cycle = (days - 1).div_euclid(10_631);
    let rest = days - 10_631 * cycle + 354;
    let year = (10_985 - rest) / 5316 * (50 * rest / 17_719) + rest / 5670 * (43 * rest / 15_238);
    let rest = rest - (30 - year) / 15 * (17_719 * year / 50) - year / 16 * (15_238 * year / 43) + 29;
    let month = 24 * rest / 709;
    let name = HIJRI_MONTHS[(month.clamp(1, 12) - 1) as usize];
    format!("{} {name} {}", rest - 709 * month / 24, 30 * cycle + year - 30)
}

/// Element, animal and symbol of a day in the Chinese cycle of sixty.
pub fn day_pillar(date: NaiveDate) -> (&'static str, &'static str, &'static str) {
    let place = (i64::from(date.num_days_from_ce()) + 1_721_425 + 49).rem_euclid(60) as usize;
    let (animal, symbol) = ANIMALS[place % 12];
    (ELEMENTS[place % 10 / 2], animal, symbol)
}

/// The same for the solar month, which begins with every second of the 24 solar terms.
pub fn month_pillar(date: NaiveDate, sun: f64) -> (&'static str, &'static str, &'static str) {
    // The Tiger month opens the year, when the Sun is at 315 degrees, about 4 February.
    let month = part(sun - 315.0, 12);
    let year = date.year() - i32::from(date.month() <= 2 && month >= 10);
    let year_stem = (year - 4).rem_euclid(10) as usize;
    let stem = (year_stem % 5 * 2 + 2 + month) % 10;
    let (animal, symbol) = ANIMALS[(month + 2) % 12];
    (ELEMENTS[stem / 2], animal, symbol)
}

/// The lunar day of the Vedic calendar.
pub fn tithi(angle: f64) -> String {
    match part(angle, 30) {
        29 => "Amavasya".into(),
        n if n < 15 => format!("Shukla {}", TITHIS[n]),
        n => format!("Krishna {}", TITHIS[n - 15]),
    }
}

/// The lunar month, estimated from where the full Moon of this season stands.
pub fn masa(sidereal_sun: f64) -> &'static str {
    MASAS[part(sidereal_sun + 180.0 - 346.67, 12)]
}

pub fn vara(date: NaiveDate) -> &'static str {
    VARAS[date.weekday().num_days_from_sunday() as usize]
}

/// The clock time `hours` from `now`, with the weekday when it is another day.
pub fn until(now: DateTime<Local>, hours: f64) -> String {
    let end = now + TimeDelta::seconds((hours * 3600.0) as i64);
    let format = if end.date_naive() == now.date_naive() { "%H:%M" } else { "%a %H:%M" };
    end.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> f64 {
        day(text.parse().unwrap())
    }

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    /// Published positions for noon of 1 January 2000.
    #[test]
    fn positions_match_an_almanac() {
        let known = [280.37, 223.3, 271.9, 241.6, 327.96, 25.25, 40.4];
        for (body, known) in bodies(at("2000-01-01T12:00:00Z")).iter().zip(known) {
            let allowed = if body.name == "Moon" { 1.0 } else { 0.4 };
            assert!(apart(body.longitude - known).abs() < allowed, "{} {}", body.name, body.longitude);
        }
        let saturn = |time: &str| bodies(at(time)).iter().find(|b| b.name == "Mercury").unwrap().retrograde;
        assert!(saturn("2025-03-25T00:00:00Z"));
        assert!(!saturn("2025-05-01T00:00:00Z"));
    }

    #[test]
    fn phases_match_an_almanac() {
        let angle = |time: &str| turn(moon(at(time)) - sun(at(time)));
        let full = angle("2025-03-14T06:55:00Z");
        assert!((full - 180.0).abs() < 1.0, "{full}");
        assert_eq!(phase(full).0, "Full Moon");
        assert!(lit(full) > 99.9);
        let new = angle("2025-03-29T10:58:00Z");
        assert!(apart(new).abs() < 1.0, "{new}");
        assert_eq!(phase(new).0, "New Moon");
        assert_eq!(phase(90.0), ("First Quarter", "🌓", true));
        assert_eq!(phase(270.0), ("Last Quarter", "🌗", false));
        assert_eq!((phase(359.0).0, phase(22.4).0, phase(22.6).0), ("New Moon", "New Moon", "Waxing Crescent"));
        assert!((age(180.0) - 14.765).abs() < 0.01);
    }

    #[test]
    fn angles_become_names() {
        assert_eq!(place(42.0833334), "Taurus 12°05'");
        assert_eq!(place(-0.01), "Pisces 29°59'");
        assert_eq!((part(0.0, 28), part(12.85, 28), part(12.86, 28), part(359.999, 28)), (0, 0, 1, 27));
        assert_eq!((lodge(0.0), lodge(359.99)), (0, 27));
        assert!((ayanamsa(0.0) - 23.853).abs() < 0.001);
    }

    /// The end of a void course is the moment the Moon enters the next sign.
    #[test]
    fn a_void_moon_ends_with_its_sign() {
        let (mut void, mut aspects) = (0, 0);
        for hour in 0..24 * 28 {
            let start = at("2025-03-01T00:00:00Z") + f64::from(hour) / 24.0;
            match course(start) {
                Course::Void(hours) => {
                    void += 1;
                    assert!((0.0..72.0).contains(&hours));
                    let (before, after) = (moon(start + (hours - 0.1) / 24.0), moon(start + (hours + 0.1) / 24.0));
                    assert_eq!((part(before, 12) + 1) % 12, part(after, 12));
                }
                Course::Aspect(name, hours) => {
                    aspects += 1;
                    assert!(hours >= 0.0 && name.contains(' '));
                    assert_eq!(part(moon(start), 12), part(moon(start + hours / 24.0 - 0.001), 12));
                }
            }
        }
        assert!(void > 20 && aspects > 300, "{void} {aspects}");
    }

    #[test]
    fn a_full_moon_is_the_next_opposition_to_the_sun() {
        let start = at("2025-03-14T05:00:00Z");
        let Course::Aspect(name, hours) = course(start) else { panic!("void") };
        assert_eq!(name, "opposition Sun");
        assert!(hours < 4.0, "{hours}");
    }

    #[test]
    fn calendars_match_known_days() {
        // The first day of the calendar, and Ramadan 1445 by the tables.
        assert_eq!(hijri(date("0622-07-19")), "1 Muharram 1");
        assert_eq!(hijri(date("2024-03-11")), "1 Ramadan 1445");
        // 1 January 2000 was a day of Earth and Horse; 7 February 1984 opened a cycle's year.
        assert_eq!(day_pillar(date("2000-01-01")), ("Earth", "Horse", "🐴"));
        let month = |day: &str| {
            let (element, animal, _) = month_pillar(date(day), sun(at(&format!("{day}T12:00:00Z"))));
            format!("{element} {animal}")
        };
        assert_eq!(month("2024-02-10"), "Fire Tiger");
        assert_eq!(month("2024-01-10"), "Wood Ox");
        assert_eq!(month("2024-12-20"), "Fire Rat");
        assert_eq!((tithi(1.0).as_str(), tithi(179.0).as_str()), ("Shukla Pratipada", "Shukla Purnima"));
        assert_eq!((tithi(181.0).as_str(), tithi(350.0).as_str()), ("Krishna Pratipada", "Amavasya"));
        assert_eq!(vara(date("2000-01-01")), "Shanivara");
    }

    #[test]
    fn end_times_name_another_day() {
        let now: DateTime<Local> = date("2025-03-14").and_hms_opt(20, 0, 0).unwrap().and_local_timezone(Local).unwrap();
        assert_eq!(until(now, 1.5), "21:30");
        assert_eq!(until(now, 11.0), "Sat 07:00");
    }
}
