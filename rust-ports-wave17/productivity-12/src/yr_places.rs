//! What was typed into the weather search: a place and maybe a day, and the places that fit.
use crate::kit::{self, text};
use chrono::{Datelike, Days, NaiveDate, Weekday};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web::Request};

/// The forecast reaches this many days, today included.
pub const DAYS: u64 = 9;

const MONTHS: [&[&str]; 12] = [
    &["january", "jan", "januar"],
    &["february", "feb", "februar"],
    &["march", "mar", "mars"],
    &["april", "apr"],
    &["may", "mai"],
    &["june", "jun", "juni"],
    &["july", "jul", "juli"],
    &["august", "aug"],
    &["september", "sep", "sept"],
    &["october", "oct", "oktober", "okt"],
    &["november", "nov"],
    &["december", "dec", "desember", "des"],
];

const WEEKDAYS: [(Weekday, &[&str]); 7] = [
    (Weekday::Mon, &["monday", "mon", "mandag", "man"]),
    (Weekday::Tue, &["tuesday", "tue", "tues", "tirsdag", "tir"]),
    (Weekday::Wed, &["wednesday", "wed", "onsdag", "ons"]),
    (Weekday::Thu, &["thursday", "thu", "thurs", "torsdag", "tor"]),
    (Weekday::Fri, &["friday", "fri", "fredag", "fre"]),
    (Weekday::Sat, &["saturday", "sat", "lordag", "lor"]),
    (Weekday::Sun, &["sunday", "sun", "sondag", "son"]),
];

/// Small letters without the marks that people leave out while typing.
fn plain(word: &str) -> String {
    let base = |c: char| match c {
        'å' | 'à' | 'á' | 'â' | 'ã' | 'ä' => 'a',
        'ø' | 'ö' | 'ó' | 'ò' | 'ô' | 'õ' => 'o',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'ü' | 'ú' | 'ù' | 'û' => 'u',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ç' => 'c',
        'ñ' => 'n',
        _ => c,
    };
    word.to_lowercase().chars().map(base).collect::<String>().replace('æ', "ae")
}

/// `24`, `24.` or `24th`.
fn day_number(word: &str) -> Option<u32> {
    let digits = ["st", "nd", "rd", "th", "."].iter().find_map(|end| word.strip_suffix(end)).unwrap_or(word);
    let fits = matches!(digits.len(), 1 | 2) && digits.bytes().all(|b| b.is_ascii_digit());
    digits.parse().ok().filter(|day| fits && (1..=31).contains(day))
}

#[derive(Debug, PartialEq)]
pub struct Wish {
    pub place: String,
    pub day: Option<NaiveDate>,
}

/// Splits `Oslo next Friday` into the place and the day. Days without a forecast are dropped.
pub fn wish(typed: &str, today: NaiveDate) -> Wish {
    let typed: Vec<&str> = typed.split_whitespace().collect();
    let words: Vec<String> = typed.iter().map(|word| plain(word)).collect();
    let (mut place, mut next, mut offset) = (vec![], false, None);
    let (mut weekday, mut month, mut number) = (None, None, None);
    let mut index = 0;
    while let Some(word) = words.get(index).map(String::as_str) {
        let follows = words.get(index + 1).map(String::as_str);
        match (word, follows) {
            ("i", Some("dag")) => (offset, index) = (Some(0), index + 1),
            ("i", Some("morgen")) => (offset, index) = (Some(1), index + 1),
            ("today" | "idag", _) => offset = Some(0),
            ("tomorrow" | "morgen", _) => offset = Some(1),
            ("next" | "neste", _) => next = true,
            _ => {
                if let Some(at) = MONTHS.iter().position(|names| names.contains(&word)) {
                    month = Some((at as u32 + 1, index));
                } else if let Some(day) = day_number(word) {
                    number = Some(day);
                } else if let Some((day, _)) = WEEKDAYS.iter().find(|(_, names)| names.contains(&word)) {
                    weekday = Some(*day);
                } else {
                    place.push(index);
                }
            }
        }
        index += 1;
    }
    // A month alone names no day; it may well be a place, such as Mars in France.
    if let (Some((_, at)), None) = (month, number) {
        place.push(at);
        place.sort_unstable();
    }
    if place.is_empty() {
        // Only day words: then they were meant as a place, such as Son or Tor.
        return Wish { place: typed.join(" "), day: None };
    }
    let ahead = |days: u64| today.checked_add_days(Days::new(days));
    let fits = |day: &NaiveDate| {
        number.is_none_or(|number| day.day() == number) && month.is_none_or(|(month, _)| day.month() == month) && weekday.is_none_or(|weekday| day.weekday() == weekday)
    };
    let day = if let Some(days) = offset {
        ahead(days)
    } else if number.is_some() {
        // Only days with a forecast count, so there is no need to look further.
        (0..DAYS).filter_map(ahead).find(fits)
    } else if weekday.is_some() {
        // Today's weekday means next week; "next" adds a week.
        (1..=7).filter_map(ahead).find(|day| Some(day.weekday()) == weekday).and_then(|day| day.checked_add_days(Days::new(if next { 7 } else { 0 })))
    } else {
        None
    };
    let last = ahead(DAYS - 1).unwrap_or(today);
    let place: Vec<&str> = place.into_iter().map(|at| typed[at]).collect();
    Wish { place: place.join(" "), day: day.filter(|day| (today..=last).contains(day)) }
}

/// Four decimals are about ten metres; MET Norway accepts no more.
pub fn degrees(value: f64) -> String {
    // Adding zero turns a rounded -0 into 0.
    format!("{:.4}", (value * 10_000.0).round() / 10_000.0 + 0.0)
}

/// A coordinate that arrives as text or as a number.
fn coordinate(value: &Value, limit: f64) -> Option<f64> {
    let number = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())?;
    (number.is_finite() && number.abs() <= limit).then_some(number)
}

/// The position of a saved or found place.
pub fn position(place: &Value) -> Option<(f64, f64)> {
    Some((coordinate(&place["lat"], 90.0)?, coordinate(&place["lon"], 180.0)?))
}

fn kind(raw: &Value) -> &str {
    let kind = text(raw, "addresstype");
    if kind.is_empty() { text(raw, "type") } else { kind }
}

fn sign(kind: &str) -> &'static str {
    match kind {
        "house" | "building" | "road" | "street" | "residential" => "🏠",
        "neighbourhood" | "suburb" | "quarter" | "village" | "hamlet" => "🏘️",
        "city" | "town" => "🏙️",
        "municipality" => "🏛️",
        "county" | "state" | "region" => "🗺️",
        "country" => "🌍",
        _ => "📍",
    }
}

/// `Bergen, Vestland, Norway`.
fn label(raw: &Value) -> String {
    let address = &raw["address"];
    let first_of = |keys: &[&str]| keys.iter().map(|key| text(address, key)).find(|name| !name.is_empty()).unwrap_or_default().to_owned();
    let own = Some(text(raw, "name")).filter(|name| !name.is_empty()).or_else(|| text(raw, "display_name").split(',').next()).unwrap_or_default();
    let mut own = own.trim().to_owned();
    let kind = kind(raw);
    if kind == "municipality" && !["municipality", "kommune"].iter().any(|word| own.to_lowercase().contains(word)) {
        own += " Municipality";
    }
    let mut parts = vec![own];
    if !matches!(kind, "city" | "town" | "municipality" | "county" | "state" | "country") {
        parts.push(first_of(&["city", "town", "village", "municipality"]));
    }
    parts.push(first_of(&["county", "state"]));
    parts.push(first_of(&["country"]));
    let mut kept: Vec<String> = vec![];
    for part in parts {
        let part = ui::clean_line(&part, 120);
        if !part.is_empty() && !kept.contains(&part) {
            kept.push(part);
        }
    }
    kept.join(", ")
}

/// How well a result fits. The more exact and the closer to what was typed, the higher.
fn score(raw: &Value, typed: &str) -> i32 {
    let address = &raw["address"];
    let mut points = match kind(raw) {
        "house" => 100,
        "building" => 90,
        "road" | "street" => 80,
        "neighbourhood" => 70,
        "suburb" => 60,
        "city" => 50,
        "town" => 45,
        "village" => 40,
        "hamlet" => 35,
        "municipality" => 20,
        "county" => 10,
        "state" => 5,
        "country" => 1,
        _ => 30,
    };
    match text(raw, "class") {
        "place" => points += 10,
        "boundary" if text(raw, "type") == "administrative" => points -= 5,
        _ => {}
    }
    if address["postcode"].is_string() {
        points += 5;
    }
    if address["city"].is_string() && address["municipality"].is_string() && address["city"] != address["municipality"] {
        points += 3;
    }
    let (name, typed) = (plain(&label(raw)), plain(typed));
    let first = name.split(',').next().unwrap_or_default();
    points + match () {
        () if first == typed => 200,
        () if first.strip_prefix(typed.as_str()).is_some_and(|rest| rest.starts_with(' ')) => 180,
        () if first.starts_with(&typed) => 100,
        () if name.contains(&typed) => 50,
        () => 0,
    }
}

/// The results as rows, best first.
fn rank(answer: &[Value], typed: &str) -> Vec<Value> {
    let mut found: Vec<(i32, Value)> = vec![];
    for raw in answer.iter().take(50) {
        let (name, Some((lat, lon))) = (label(raw), position(raw)) else { continue };
        let sign = sign(kind(raw));
        if name.is_empty() || found.iter().any(|(_, other)| other["name"] == name && other["sign"] == sign) {
            continue;
        }
        let id = kit::id(&raw["place_id"]);
        let key = if id.is_empty() { format!("coord:{lat:.3},{lon:.3}") } else { format!("osm:{id}") };
        found.push((score(raw, typed), json!({"key": key, "name": name, "sign": sign, "lat": lat, "lon": lon})));
    }
    found.sort_by_key(|(points, _)| -points);
    found.into_iter().map(|(_, place)| place).collect()
}

/// One search. OpenStreetMap allows a request per second and none while somebody is still typing.
pub async fn search(place: &str) -> Result<Vec<Value>, kit::Fault> {
    static LAST: tokio::sync::Mutex<Option<tokio::time::Instant>> = tokio::sync::Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some(last) = *last {
        tokio::time::sleep_until(last + std::time::Duration::from_millis(1100)).await;
    }
    let url = kit::address("https://nominatim.openstreetmap.org/search", &[("format", "json"), ("addressdetails", "1"), ("q", place)]);
    let reply = Request::get(url).header("Accept-Language", "en").send().await;
    *last = Some(tokio::time::Instant::now());
    let answer = kit::judge(reply?, "The place search of OpenStreetMap")?;
    let answer = answer.as_array().ok_or_else(|| kit::Fault::titled("Unreadable Answer", "The place search of OpenStreetMap sent no list of places."))?;
    Ok(rank(answer, place))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_told_from_places() {
        // A Friday.
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let cases = [
            ("Oslo", "Oslo", None), ("Oslo today", "Oslo", Some(25)), ("Tromsø i morgen", "Tromsø", Some(26)), ("i dag Bodø", "Bodø", Some(25)),
            ("Mo i Rana", "Mo i Rana", None), ("London Sunday", "London", Some(27)), ("Oslo lørdag", "Oslo", Some(26)), ("Oslo Friday", "Oslo", Some(1)),
            ("Oslo next friday", "Oslo", None), ("Oslo 28.", "Oslo", Some(28)), ("Oslo dec 31st", "Oslo", Some(31)), ("Oslo 2 januar", "Oslo", Some(2)),
            ("Oslo 3 jan", "Oslo", None), ("Oslo Monday 28", "Oslo", Some(28)), ("Oslo Monday 29", "Oslo", None), ("Mars", "Mars", None), ("Mars France", "Mars France", None),
            ("Son", "Son", None), ("Москва tomorrow", "Москва", Some(26)), ("", "", None), ("🌍 99", "🌍 99", None),
        ];
        for (typed, place, day) in cases {
            let wish = wish(typed, today);
            assert_eq!((wish.place.as_str(), wish.day.map(|day| day.day())), (place, day), "{typed}");
        }
        assert_eq!(wish("Oslo", NaiveDate::MAX).day, None);
        assert_eq!(wish("Oslo sunday", NaiveDate::MAX).day, None);
    }

    #[test]
    fn results_are_named_and_sorted() {
        let answer = [
            json!({"place_id": 1, "lat": "59.97", "lon": "10.73", "class": "boundary", "type": "administrative", "addresstype": "county", "name": "Oslo", "address": {"county": "Oslo", "country": "Norway"}}),
            json!({"place_id": 2, "lat": "59.9133", "lon": "10.7389", "class": "place", "type": "city", "addresstype": "city", "name": "Oslo", "address": {"city": "Oslo", "country": "Norway"}}),
            json!({"place_id": 3, "lat": "48.1", "lon": "-96.1", "addresstype": "village", "name": "Oslo", "address": {"village": "Oslo", "county": "Marshall County", "country": "United States"}}),
            json!({"place_id": 4, "lat": "x", "lon": "1", "name": "Oslo"}),
            json!({"lat": 91, "lon": 1, "name": "Oslo"}),
            json!(null),
            json!({"lat": 1.23456, "lon": 2, "addresstype": "municipality", "display_name": "Asker, Akershus", "address": {}}),
        ];
        let found = rank(&answer, "oslo");
        let names: Vec<&str> = found.iter().map(|place| text(place, "name")).collect();
        assert_eq!(names, ["Oslo, Norway", "Oslo, Marshall County, United States", "Oslo, Norway", "Asker Municipality"]);
        assert_eq!((&found[0]["key"], &found[0]["sign"], &found[3]["key"]), (&json!("osm:2"), &json!("🏙️"), &json!("coord:1.235,2.000")));
        assert_eq!((degrees(59.913345), degrees(-0.00001)), ("59.9133".into(), "0.0000".into()));
    }
}
