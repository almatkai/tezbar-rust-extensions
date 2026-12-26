//! Cities, time zones, steps on a clock and the sun.
use crate::kit::{self, text};
use chrono::{DateTime, Duration, NaiveDate, Offset, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};

pub type At = DateTime<Tz>;

pub const DEFAULTS: [&str; 6] = [
    "America/Los_Angeles|San Francisco",
    "America/New_York|New York",
    "Europe/London|London",
    "Europe/Paris|Paris",
    "Asia/Kuala_Lumpur|Kuala Lumpur",
    "Asia/Tokyo|Tokyo",
];
const UTC: (&str, &str) = ("Etc/UTC|UTC", "UTC (GMT+0)");

pub struct City {
    name: String,
    ascii: String,
    pub label: String,
    /// What a search looks through.
    words: String,
    population: f64,
    pub lat: f64,
    pub lng: f64,
    zone: Tz,
}

impl City {
    /// From `[city, city_ascii, state_ansi, province, country, pop, lat, lng, timezone]`.
    /// A zone that nobody can compute with is left out.
    pub fn read(raw: &Value) -> Option<Self> {
        let part = |at: usize| kit::line(raw[at].as_str().unwrap_or_default());
        let (name, ascii, state, province, country) = (part(0), part(1), part(2), part(3), part(4));
        let zone = raw[8].as_str()?.parse().ok()?;
        if name.is_empty() {
            return None;
        }
        let label = if province.is_empty() || province == name { format!("{name}, {country}") } else { format!("{name}, {province}, {country}") };
        let words = [name.as_str(), &ascii, &state, &province, &country].join(",").to_lowercase();
        let number = |at: usize| raw[at].as_f64().unwrap_or(0.0);
        Some(Self { label, words, population: number(5), lat: number(6), lng: number(7), zone, name, ascii })
    }

    pub fn id(&self) -> String {
        format!("{}|{}", self.zone.name(), self.name)
    }
}

/// The part of an entry of the city list that is kept.
pub fn pack(entry: &Value) -> Value {
    json!([entry["city"], entry["city_ascii"], entry["state_ansi"], entry["province"], entry["country"], entry["pop"], entry["lat"], entry["lng"], entry["timezone"]])
}

/// Several names lead to the same zone, and the system may use an old one.
fn same_name(zone: Tz) -> &'static str {
    match zone.name() {
        "Asia/Calcutta" => "Asia/Kolkata",
        "Asia/Katmandu" => "Asia/Kathmandu",
        "Asia/Rangoon" => "Asia/Yangon",
        "Asia/Saigon" => "Asia/Ho_Chi_Minh",
        "Asia/Dacca" => "Asia/Dhaka",
        "Asia/Macao" => "Asia/Macau",
        "Asia/Chongqing" | "Asia/Chungking" | "Asia/Harbin" | "PRC" => "Asia/Shanghai",
        "Asia/Kashgar" => "Asia/Urumqi",
        "Asia/Tel_Aviv" | "Israel" => "Asia/Jerusalem",
        "Japan" => "Asia/Tokyo",
        "Singapore" => "Asia/Singapore",
        "Hongkong" => "Asia/Hong_Kong",
        "Africa/Asmera" => "Africa/Asmara",
        "Atlantic/Faeroe" => "Atlantic/Faroe",
        "America/Buenos_Aires" => "America/Argentina/Buenos_Aires",
        "America/Catamarca" => "America/Argentina/Catamarca",
        "America/Cordoba" => "America/Argentina/Cordoba",
        "America/Jujuy" => "America/Argentina/Jujuy",
        "America/Mendoza" => "America/Argentina/Mendoza",
        "America/Indianapolis" | "America/Fort_Wayne" => "America/Indiana/Indianapolis",
        "America/Louisville" => "America/Kentucky/Louisville",
        "America/Godthab" => "America/Nuuk",
        "America/Coral_Harbour" => "America/Atikokan",
        "America/Montreal" | "America/Nipigon" | "America/Thunder_Bay" => "America/Toronto",
        "Europe/Kiev" | "Europe/Uzhgorod" | "Europe/Zaporozhye" => "Europe/Kyiv",
        "GB" => "Europe/London",
        "Pacific/Truk" => "Pacific/Chuuk",
        "Pacific/Ponape" => "Pacific/Pohnpei",
        "US/Pacific" => "America/Los_Angeles",
        "US/Mountain" => "America/Denver",
        "US/Central" => "America/Chicago",
        "US/Eastern" => "America/New_York",
        "UTC" | "UCT" | "GMT" | "Zulu" | "Universal" | "Greenwich" | "Etc/UCT" | "Etc/GMT" | "Etc/Zulu" | "Etc/Universal" | "Etc/Greenwich" => "Etc/UTC",
        name => name,
    }
}

pub fn same(a: Tz, b: Tz) -> bool {
    same_name(a) == same_name(b)
}

/// The zone of `zone|city` or of a bare zone.
pub fn zone(id: &str) -> Option<Tz> {
    id.split('|').next()?.parse().ok()
}

/// The city that an id stands for. A bare zone is the city it is named after, or its largest one.
pub fn city<'a>(cities: &'a [City], id: &str) -> Option<&'a City> {
    let zone = zone(id)?;
    let name = id.split_once('|').map_or_else(|| bare(id), |(_, name)| name.to_owned());
    if let Some(exact) = cities.iter().find(|city| city.zone == zone && city.name == name) {
        return Some(exact);
    }
    let near = || cities.iter().filter(|city| same(city.zone, zone));
    near().find(|city| city.name == name || city.ascii == name).or_else(|| near().max_by(|a, b| a.population.total_cmp(&b.population)))
}

fn bare(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).replace('_', " ")
}

pub fn name(cities: &[City], id: &str) -> String {
    match id.split_once('|') {
        Some((_, name)) => name.to_owned(),
        None => city(cities, id).map_or_else(|| bare(id), |city| city.name.clone()),
    }
}

/// Id and label of the cities that hold every word, those named like it first, large ones first.
pub fn search(cities: &[City], query: &str, most: usize) -> Vec<(String, String)> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return vec![];
    }
    let mut found: Vec<(String, String)> = vec![];
    if UTC.0.to_lowercase().contains(&query) || UTC.1.to_lowercase().contains(&query) {
        found.push((UTC.0.into(), UTC.1.into()));
    }
    let rank = |city: &City| {
        let own = [city.name.to_lowercase(), city.ascii.to_lowercase()];
        let any = |test: fn(&str, &str) -> bool| own.iter().any(|name| test(name, &query));
        if any(|name, query| name == query) {
            0
        } else if any(|name, query| name.starts_with(query)) {
            1
        } else if any(|name, query| name.contains(query)) {
            2
        } else {
            3
        }
    };
    let mut hits: Vec<(u8, &City)> = cities.iter().filter(|city| query.split_whitespace().all(|word| city.words.contains(word))).map(|city| (rank(city), city)).collect();
    hits.sort_by(|(a, x), (b, y)| a.cmp(b).then(y.population.total_cmp(&x.population)));
    for (_, city) in hits {
        if found.len() >= most {
            break;
        }
        let id = city.id();
        if !found.iter().any(|(known, _)| *known == id) {
            found.push((id, city.label.clone()));
        }
    }
    found
}

/// Minutes ahead of Greenwich.
pub fn offset(at: &At) -> i64 {
    i64::from(at.offset().fix().local_minus_utc()) / 60
}

/// By the offset at the cursor and then by name, or as the user arranged them.
pub fn sort(cities: &[City], ids: &mut [String], cursor: DateTime<Utc>, order: &str) {
    if order == "custom" {
        return;
    }
    let key = |id: &String| {
        let ahead = zone(id).map_or(0, |zone| offset(&cursor.with_timezone(&zone)));
        (if order == "offset-desc" { -ahead } else { ahead }, name(cities, id).to_lowercase())
    };
    ids.sort_by_cached_key(key);
}

/// The moments at which the clock shows this time: usually one, two when an hour is repeated, none
/// when it is skipped.
fn moments(day: NaiveDate, minutes: i64, zone: Tz) -> Vec<At> {
    let local = day.and_hms_opt(0, 0, 0).and_then(|start| start.checked_add_signed(Duration::minutes(minutes)));
    let Some(found) = local.map(|local| zone.from_local_datetime(&local)) else { return vec![] };
    found.earliest().into_iter().chain(found.latest()).collect()
}

/// The nearest multiple of `step` minutes on the clock after or before `time`.
pub fn snap(time: At, step: i64, forward: bool) -> At {
    let step = step.clamp(1, 1440);
    let seconds = i64::from(time.num_seconds_from_midnight());
    let first = if forward { seconds.div_euclid(step * 60) } else { -(-seconds).div_euclid(step * 60) };
    // Around a change of the clock the nearest one is not always the next one in the order of the
    // clock, so three hours on both sides are looked at.
    let window = 180 / step + 1;
    let distance = |at: &At| if forward { *at - time } else { time - *at };
    let near = (-window..=window).flat_map(|n| moments(time.date_naive(), (first + n) * step, time.timezone()));
    let found = near.filter(|at| distance(at) > Duration::zero()).min_by_key(|at| distance(at));
    found.unwrap_or_else(|| time + Duration::minutes(if forward { step } else { -step }))
}

pub fn clock(at: &At, whole_day: bool) -> String {
    at.format(if whole_day { "%H:%M" } else { "%-I:%M %p" }).to_string()
}

/// `GMT+5:30`
pub fn gmt(minutes: i64) -> String {
    let (sign, rest) = (if minutes < 0 { '-' } else { '+' }, minutes.abs() % 60);
    let hours = minutes.abs() / 60;
    if rest == 0 { format!("GMT{sign}{hours}") } else { format!("GMT{sign}{hours}:{rest:02}") }
}

/// `+3 hrs`, and with minutes `+3:30` in the list or `+3h 30m` in the timeline.
pub fn delta(minutes: i64, list: bool) -> String {
    let (sign, hours, rest) = (if minutes < 0 { '-' } else { '+' }, minutes.abs() / 60, minutes.abs() % 60);
    match rest {
        _ if minutes == 0 => "same".into(),
        0 => format!("{sign}{hours} hr{}", if hours == 1 { "" } else { "s" }),
        _ if list => format!("{sign}{hours}:{rest:02}"),
        _ => format!("{sign}{hours}h {rest}m"),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hours {
    Sleep,
    Work,
    Between,
}

pub fn hours(hour: u32) -> Hours {
    match hour {
        22.. | 0..=5 => Hours::Sleep,
        9..=16 => Hours::Work,
        _ => Hours::Between,
    }
}

/// Sunrise and sunset of the day whose noon this is, after SunCalc (Vladimir Agafonkin, BSD-2-Clause).
/// None where the sun does not rise or set.
pub fn sun(lat: f64, lng: f64, noon: DateTime<Utc>) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    const DAY: f64 = 86_400_000.0;
    // From the epoch of Unix to noon of 1 January 2000, in days.
    const START: f64 = 10_957.5;
    const TURN: f64 = std::f64::consts::TAU;
    let (west, phi) = (-lng.to_radians(), lat.to_radians());
    let days = noon.timestamp_millis() as f64 / DAY - START;
    let cycle = (days - 0.0009 - west / TURN + 0.5).floor();
    let transit = |angle: f64| 0.0009 + (angle + west) / TURN + cycle;
    let mean = (357.5291 + 0.985_600_28 * transit(0.0)).to_radians();
    let center = (1.9148 * mean.sin() + 0.02 * (2.0 * mean).sin() + 0.0003 * (3.0 * mean).sin()).to_radians();
    let longitude = mean + center + 102.9372_f64.to_radians() + std::f64::consts::PI;
    let declination = (23.4397_f64.to_radians().sin() * longitude.sin()).asin();
    let exact = |at: f64| at + 0.0053 * mean.sin() - 0.0069 * (2.0 * longitude).sin();
    let angle = (((-0.833_f64).to_radians().sin() - phi.sin() * declination.sin()) / (phi.cos() * declination.cos())).acos();
    if !angle.is_finite() {
        return None;
    }
    let (middle, set) = (exact(transit(0.0)), exact(transit(angle)));
    let moment = |at: f64| DateTime::from_timestamp_millis(((at + START) * DAY).round() as i64);
    Some((moment(2.0 * middle - set)?, moment(set)?))
}

/// The zone of this computer.
pub fn system() -> Tz {
    iana_time_zone::get_timezone().ok().and_then(|name| name.parse().ok()).unwrap_or(Tz::Etc__UTC)
}

/// Whether the system shows the hours of the day from 0 to 23.
#[cfg(windows)]
pub fn whole_day() -> bool {
    use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_ITIME};
    let mut found = [0u16; 4];
    // SAFETY: a null name means the settings of the user, and the length is that of the buffer.
    let written = unsafe { GetLocaleInfoEx(std::ptr::null(), LOCALE_ITIME, found.as_mut_ptr(), found.len() as i32) };
    written < 2 || found[0] == u16::from(b'1')
}

#[cfg(target_os = "macos")]
pub fn whole_day() -> bool {
    use core_foundation_sys::{base::CFRelease, date_formatter::CFDateFormatterCreateDateFormatFromTemplate, locale::CFLocaleCopyCurrent, string::*};
    let mut found = [0u8; 64];
    // SAFETY: every reference is checked for null before its use, released once and not used after
    // that; the length is that of the buffer.
    unsafe {
        let locale = CFLocaleCopyCurrent();
        let template = CFStringCreateWithCString(std::ptr::null(), c"j".as_ptr(), kCFStringEncodingUTF8);
        if !locale.is_null() && !template.is_null() {
            let format = CFDateFormatterCreateDateFormatFromTemplate(std::ptr::null(), template, 0, locale);
            if !format.is_null() {
                CFStringGetCString(format, found.as_mut_ptr().cast(), found.len() as isize, kCFStringEncodingUTF8);
                CFRelease(format.cast());
            }
        }
        for held in [locale.cast::<std::ffi::c_void>(), template.cast()] {
            if !held.is_null() {
                CFRelease(held);
            }
        }
    }
    !found.contains(&b'a')
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn whole_day() -> bool {
    true
}

/// Reads the entries of the city list, in either form.
pub fn cities(list: &Value) -> Vec<City> {
    kit::array(list).iter().take(50_000).filter_map(City::read).collect()
}

/// The ids and the base of a store: `{ids: [...], base: "..."}`.
pub fn kept(store: &Value) -> (Vec<String>, Option<String>) {
    let good = |id: &&str| zone(id).is_some() && id.len() < 300;
    let ids = match store["ids"].as_array() {
        Some(ids) => ids.iter().filter_map(Value::as_str).filter(good).take(100).map(str::to_owned).collect(),
        None => DEFAULTS.map(str::to_owned).to_vec(),
    };
    (ids, Some(text(store, "base")).filter(good).map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str, zone: Tz) -> At {
        raw.parse::<DateTime<Utc>>().unwrap().with_timezone(&zone)
    }

    fn list() -> Vec<City> {
        cities(&json!([
            ["New York", "New York", "NY", "New York", "United States of America", 13_524_139, 40.75, -73.98, "America/New_York"],
            ["Buffalo", "Buffalo", "NY", "New York", "United States of America", 647_778, 42.88, -78.88, "America/New_York"],
            ["São Paulo", "Sao Paulo", null, "São Paulo", "Brazil", 14_433_147, -23.55, -46.62, "America/Sao_Paulo"],
            ["York", "York", null, "York", "United Kingdom", 158_947, 53.97, -1.08, "Europe/London"],
            ["London", "London", null, "Westminster", "United Kingdom", 7_994_104, 51.49, -0.11, "Europe/London"],
            ["Mumbai", "Mumbai", null, "Maharashtra", "India", 15_834_918, 19.01, 72.85, "Asia/Kolkata"],
            ["Kolkata", "Kolkata", null, "West Bengal", "India", 9_709_196, 22.49, 88.32, "Asia/Kolkata"],
            ["Nowhere", "Nowhere", null, null, "X", 1, 0, 0, "Mars/Base"],
            "nonsense",
        ]))
    }

    #[test]
    fn cities_are_found_by_name_first() {
        let cities = list();
        let found = |query: &str| search(&cities, query, 10).into_iter().map(|(_, label)| label).collect::<Vec<_>>();
        assert_eq!(cities.len(), 7);
        assert_eq!(found("york"), ["York, United Kingdom", "New York, United States of America", "Buffalo, New York, United States of America"]);
        assert_eq!(found("sao PAULO"), ["São Paulo, Brazil"]);
        assert_eq!(found("utc"), ["UTC (GMT+0)"]);
        assert!(found(" ").is_empty() && found("mars").is_empty());
        assert_eq!(search(&cities, "a", 2).len(), 2);
    }

    #[test]
    fn a_zone_stands_for_its_city() {
        let cities = list();
        assert_eq!(name(&cities, "Asia/Calcutta"), "Mumbai");
        assert_eq!(name(&cities, "Asia/Kolkata"), "Kolkata");
        assert_eq!(name(&cities, "America/Los_Angeles|San Francisco"), "San Francisco");
        assert_eq!(name(&[], "America/Port_of_Spain"), "Port of Spain");
        assert_eq!(city(&cities, "Europe/London|York").unwrap().lat, 53.97);
        assert!(same(Tz::Asia__Calcutta, Tz::Asia__Kolkata) && same(Tz::GMT, Tz::UTC) && !same(Tz::Europe__London, Tz::UTC));
    }

    #[test]
    fn the_order_follows_the_offset_at_the_cursor() {
        let sorted = |when: &str, order: &str| {
            let mut ids = ["Asia/Tokyo|Tokyo", "Europe/London|London", "Africa/Abidjan|Abidjan", "America/New_York|New York"].map(str::to_owned);
            sort(&[], &mut ids, when.parse().unwrap(), order);
            ids.map(|id| name(&[], &id))
        };
        assert_eq!(sorted("2026-12-24T12:00:00Z", "offset-asc"), ["New York", "Abidjan", "London", "Tokyo"]);
        assert_eq!(sorted("2026-07-24T12:00:00Z", "offset-desc"), ["Tokyo", "London", "Abidjan", "New York"]);
        assert_eq!(sorted("2026-07-24T12:00:00Z", "custom")[0], "Tokyo");
    }

    #[test]
    fn steps_follow_the_clock() {
        let snapped = |from: &str, zone: Tz, step: i64, forward: bool| snap(at(from, zone), step, forward).with_timezone(&Utc).to_rfc3339();
        assert_eq!(snapped("2026-12-24T14:20:00Z", Tz::UTC, 60, true), "2026-12-24T15:00:00+00:00");
        assert_eq!(snapped("2026-12-24T14:20:00Z", Tz::UTC, 60, false), "2026-12-24T14:00:00+00:00");
        assert_eq!(snapped("2026-12-24T14:00:00Z", Tz::UTC, 60, false), "2026-12-24T13:00:00+00:00");
        assert_eq!(snapped("2026-12-24T23:50:00Z", Tz::UTC, 15, true), "2026-12-25T00:00:00+00:00");
        // Half an hour off: full hours in Kolkata.
        assert_eq!(snapped("2026-12-24T14:20:00Z", Tz::Asia__Kolkata, 60, true), "2026-12-24T14:30:00+00:00");
        // Berlin repeats the hour from two to three on 25 October 2026.
        assert_eq!(snapped("2026-10-25T00:30:00Z", Tz::Europe__Berlin, 60, true), "2026-10-25T01:00:00+00:00");
        assert_eq!(snapped("2026-10-25T01:00:00Z", Tz::Europe__Berlin, 60, false), "2026-10-25T00:00:00+00:00");
        // And skips the one from two to three on 29 March 2026.
        assert_eq!(snapped("2026-03-29T00:30:00Z", Tz::Europe__Berlin, 60, true), "2026-03-29T01:00:00+00:00");
    }

    #[test]
    fn times_and_differences_read_well() {
        let time = at("2026-12-24T14:05:00Z", Tz::Asia__Kolkata);
        assert_eq!((clock(&time, true), clock(&time, false), offset(&time)), ("19:35".into(), "7:35 PM".into(), 330));
        assert_eq!([gmt(0), gmt(330), gmt(-210), gmt(-300)], ["GMT+0", "GMT+5:30", "GMT-3:30", "GMT-5"]);
        assert_eq!([delta(0, true), delta(60, true), delta(-120, false), delta(330, true), delta(-210, false)], ["same", "+1 hr", "-2 hrs", "+5:30", "-3h 30m"]);
        assert_eq!([21, 22, 5, 6, 8, 9, 16, 17].map(hours), [Hours::Between, Hours::Sleep, Hours::Sleep, Hours::Between, Hours::Between, Hours::Work, Hours::Work, Hours::Between]);
    }

    /// The example of SunCalc's own tests.
    #[test]
    fn the_sun_rises_where_it_can() {
        let (rise, set) = sun(50.5, 30.5, "2013-03-05T00:00:00Z".parse().unwrap()).unwrap();
        assert_eq!((rise.format("%FT%T").to_string(), set.format("%FT%T").to_string()), ("2013-03-05T04:34:56".into(), "2013-03-05T15:46:57".into()));
        assert!(sun(78.2, 15.6, "2026-12-24T12:00:00Z".parse().unwrap()).is_none());
        assert!(sun(f64::NAN, 0.0, "2026-12-24T12:00:00Z".parse().unwrap()).is_none());
    }

    #[test]
    fn a_store_without_a_list_has_the_defaults() {
        assert_eq!(kept(&Value::Null).0.len(), 6);
        assert_eq!(kept(&json!({"ids": ["Asia/Tokyo|Tokyo", "Mars/Base|X", 5], "base": "nope"})), (vec!["Asia/Tokyo|Tokyo".to_owned()], None));
        assert!(kept(&json!({"ids": []})).0.is_empty());
        system();
        whole_day();
    }
}
