//! Turns the template of a shortcut and the typed arguments into a web address.
//!
//! A template holds `<name>` or `<name: {type: date, output: DD}>` for arguments and `<$name>` for
//! variables; an older form is `{%name|type=date}` and `{$name}`.
use super::yaml;
use crate::kit;
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Timelike};
use serde_json::{Map, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::web;

/// What a placeholder can depend on besides the typed text.
pub struct Setting<'a> {
    pub language: &'a str,
    pub country: &'a str,
    /// `cities[country][abbreviation]`
    pub cities: &'a Value,
    /// `weekdays[language]`: lists of seven names from Sunday on, split by spaces.
    pub weekdays: &'a Value,
    pub now: DateTime<Local>,
}

pub enum Piece {
    Text(String),
    Argument(String, Map<String, Value>),
    Variable(String, Map<String, Value>),
}

/// Splits a template. A bracket that nothing closes is plain text.
pub fn pieces(template: &str) -> Vec<Piece> {
    let mut pieces = vec![];
    let mut plain = String::new();
    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        if let Some((variable, inner, after, old)) = placeholder(rest) {
            if !plain.is_empty() {
                pieces.push(Piece::Text(std::mem::take(&mut plain)));
            }
            let (name, attributes) = if old { attributes_old(inner) } else { attributes(inner) };
            pieces.push(if variable { Piece::Variable(name, attributes) } else { Piece::Argument(name, attributes) });
            rest = after;
        } else {
            plain.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
        }
    }
    if !plain.is_empty() {
        pieces.push(Piece::Text(plain));
    }
    pieces
}

/// Whether it is a variable, what is inside, what follows, and whether it has the older form.
fn placeholder(text: &str) -> Option<(bool, &str, &str, bool)> {
    let (inner, close, old) = match text.strip_prefix('<') {
        Some(inner) => (inner, '>', false),
        None => (text.strip_prefix('{').filter(|inner| inner.starts_with(['%', '$']))?, '}', true),
    };
    let variable = inner.starts_with('$');
    let inner = if variable || old { inner.get(1..)? } else { inner };
    let (name, after) = inner.split_once(close).filter(|(name, _)| !name.is_empty() && !name.contains('\n'))?;
    Some((variable, name, after, old))
}

fn attributes(inner: &str) -> (String, Map<String, Value>) {
    if inner.contains(':') {
        if let Some((name, value)) = yaml::read(inner).and_then(|value| value.as_object()?.clone().into_iter().next()) {
            return (name, value.as_object().cloned().unwrap_or_default());
        }
    }
    (inner.trim().to_owned(), Map::new())
}

fn attributes_old(inner: &str) -> (String, Map<String, Value>) {
    let mut parts = inner.split('|');
    let name = parts.next().unwrap_or_default().to_owned();
    (name, parts.filter_map(|part| part.split_once('=')).map(|(key, value)| (key.to_owned(), Value::String(value.to_owned()))).collect())
}

/// The names of the arguments in the order in which they are typed, each with its type.
pub fn arguments(template: &str) -> Vec<(String, String)> {
    let mut names: Vec<(String, String)> = vec![];
    for piece in pieces(template) {
        if let Piece::Argument(name, attributes) = piece {
            if !names.iter().any(|(known, _)| *known == name) {
                names.push((name, attributes.get("type").map(kit::show).unwrap_or_default()));
            }
        }
    }
    names
}

/// The template with its variables only; used for the keys of includes and the namespaces.
pub fn variables(template: &str, setting: &Setting) -> String {
    let mut out = String::new();
    for piece in pieces(template) {
        match piece {
            Piece::Text(text) => out.push_str(&text),
            Piece::Variable(name, attributes) => out.push_str(&variable(&name, &attributes, setting)),
            Piece::Argument(name, _) => out.push_str(&format!("<{name}>")),
        }
    }
    out
}

fn variable(name: &str, attributes: &Map<String, Value>, setting: &Setting) -> String {
    match name {
        "language" => setting.language.into(),
        "country" => setting.country.into(),
        "now" => format(&setting.now, &output(attributes, "HH:mm")),
        _ => String::new(),
    }
}

fn output(attributes: &Map<String, Value>, otherwise: &str) -> String {
    attributes.get("output").map(kit::show).filter(|output| !output.is_empty()).unwrap_or_else(|| otherwise.into())
}

/// The finished address, or why there is none.
///
/// The typed text can never choose where the address leads: before the path begins it may only
/// consist of letters, digits, dots and hyphens.
pub fn fill(template: &str, typed: &[String], setting: &Setting) -> Result<String, String> {
    let names = arguments(template);
    let mut out = String::new();
    for piece in pieces(template) {
        match piece {
            Piece::Text(text) => out.push_str(&text),
            Piece::Variable(name, attributes) => out.push_str(&variable(&name, &attributes, setting)),
            Piece::Argument(name, attributes) => {
                let at = names.iter().position(|(known, _)| *known == name);
                let raw = at.and_then(|at| typed.get(at)).ok_or_else(|| format!("Type something for “{}” too", kit::cut(&name, 60)))?.trim();
                let value = process(raw, &attributes, setting);
                match out.split_once("://") {
                    None => return Err("This shortcut does not lead to a web page".into()),
                    Some((_, host)) if !host.contains(['/', '?', '#', '\\']) => {
                        let plain = |c: char| c.is_alphanumeric() || c == '.' || c == '-';
                        if value.is_empty() || !raw.chars().all(plain) {
                            return Err(format!("“{}” cannot be a part of a host name. Leave out the scheme and the path.", kit::cut(raw, 60)));
                        }
                    }
                    Some(_) => {}
                }
                out.push_str(&value);
            }
        }
    }
    web::safe_link(&out).ok_or_else(|| "This shortcut does not lead to a page that can be opened".into())
}

fn process(raw: &str, attributes: &Map<String, Value>, setting: &Setting) -> String {
    let attribute = |name: &str| attributes.get(name).map(kit::show).unwrap_or_default();
    let mut value = match attribute("type").as_str() {
        "date" => {
            let weekdays = kit::array(&setting.weekdays[setting.language]);
            day(raw, &setting.now, weekdays).map(|at| format(&at, &output(attributes, "YYYY-MM-DD")))
        }
        // Without a time the original takes the current one.
        "time" => Some(format(&clock(raw, &setting.now).unwrap_or(setting.now), &output(attributes, "HH:mm"))),
        "city" => city(raw, setting),
        _ => None,
    }
    .unwrap_or_else(|| raw.to_owned());
    value = match attribute("transform").as_str() {
        "uppercase" => value.to_uppercase(),
        "lowercase" => value.to_lowercase(),
        "eo-cx" => esperanto(&value),
        _ => value,
    };
    match attribute("encoding").as_str() {
        "iso-8859-1" => escape(&value),
        "none" => value,
        _ => sdk::encode_component(&value),
    }
}

/// "hh" for the own country, "at.w" for another one.
fn city(raw: &str, setting: &Setting) -> Option<String> {
    let other = raw.split_once('.').filter(|(country, city)| {
        country.len() > 1 && !city.is_empty() && country.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    });
    let (country, short) = other.unwrap_or((setting.country, raw));
    setting.cities[country][short].as_str().map(str::to_owned)
}

/// Letters with an x behind them, as Esperanto is typed on other keyboards.
fn esperanto(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(c) = letters.next() {
        let hat = match c {
            'c' => 'ĉ',
            'g' => 'ĝ',
            'h' => 'ĥ',
            'j' => 'ĵ',
            's' => 'ŝ',
            'u' => 'ŭ',
            'C' => 'Ĉ',
            'G' => 'Ĝ',
            'H' => 'Ĥ',
            'J' => 'Ĵ',
            'S' => 'Ŝ',
            'U' => 'Ŭ',
            _ => c,
        };
        let follows = if c.is_ascii_uppercase() { letters.peek().is_some_and(|x| matches!(x, 'x' | 'X')) } else { letters.peek() == Some(&'x') };
        if hat != c && follows {
            letters.next();
            out.push(hat);
        } else {
            out.push(c);
        }
    }
    out
}

/// The old `escape` of JavaScript: one byte per Latin-1 letter.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for unit in text.encode_utf16() {
        match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() || b"@*_+-./".contains(&byte) => out.push(char::from(byte)),
            Ok(byte) => out.push_str(&format!("%{byte:02X}")),
            Err(_) => out.push_str(&format!("%u{unit:04X}")),
        }
    }
    out
}

fn digits(text: &str, longest: usize) -> Option<i64> {
    (!text.is_empty() && text.len() <= longest && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

/// A day that runs over into the next months as in JavaScript: 31 April is 1 May.
fn calendar(year: i32, month: i64, day: i64) -> Option<NaiveDate> {
    let months = i64::from(year).checked_mul(12)?.checked_add(month - 1)?;
    let first = NaiveDate::from_ymd_opt(i32::try_from(months.div_euclid(12)).ok()?, u32::try_from(months.rem_euclid(12) + 1).ok()?, 1)?;
    first.checked_add_signed(TimeDelta::try_days(day - 1)?).filter(|day| (0..=9999).contains(&day.year()))
}

fn at_day(day: NaiveDate, now: &DateTime<Local>) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&day.and_time(now.time())).earliest()
}

/// Understands 2, 22.11, 22.11.2026, 11/22, 11/22/26, +1, -2 and the names of weekdays. Days
/// without a year or month are the next ones to come.
fn day(raw: &str, now: &DateTime<Local>, weekdays: &[Value]) -> Option<DateTime<Local>> {
    let today = now.date_naive();
    if let Some(day) = digits(raw.strip_suffix('.').unwrap_or(raw), 2) {
        let mut found = calendar(today.year(), today.month().into(), day)?;
        if found < today {
            found = calendar(found.year(), i64::from(found.month()) + 1, found.day().into())?;
        }
        return at_day(found, now);
    }
    if let Some((sign, days)) = raw.strip_prefix('+').map(|n| (1, n)).or_else(|| raw.strip_prefix('-').map(|n| (-1, n))) {
        let days = TimeDelta::try_days(digits(days, 9)? * sign)?;
        return at_day(today.checked_add_signed(days).filter(|day| (0..=9999).contains(&day.year()))?, now);
    }
    for (mark, day_first) in [('.', true), ('/', false)] {
        let parts: Vec<&str> = raw.split(mark).collect();
        let order = |a, b| if day_first { (b, a) } else { (a, b) };
        let (month, day, year) = match parts[..] {
            [a, b] | [a, b, ""] if parts.len() == 2 || day_first => (order(a, b).0, order(a, b).1, None),
            [a, b, year] => (order(a, b).0, order(a, b).1, Some(year)),
            _ => continue,
        };
        let (month, day) = (digits(month, 2)?, digits(day, 2)?);
        let Some(year) = year else {
            let mut found = calendar(today.year(), month, day)?;
            if found < today {
                found = calendar(found.year() + 1, found.month().into(), found.day().into())?;
            }
            return at_day(found, now);
        };
        let number = digits(year, 4)?;
        let year = match year.len() {
            2 if number < 50 => 2000 + number,
            2 => 1900 + number,
            4 => number,
            _ => return None,
        };
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        return at_day(calendar(i32::try_from(year).ok()?, month, day)?, now);
    }
    let name = raw.to_lowercase();
    let wanted = weekdays.iter().find_map(|list| list.as_str()?.split(' ').position(|known| known == name))?;
    let ahead = (u64::try_from(wanted).ok()? + 7).checked_sub(today.weekday().num_days_from_sunday().into())? % 7;
    at_day(today.checked_add_days(Days::new(if ahead == 0 { 7 } else { ahead }))?, now)
}

/// Understands 11, 11:23, 11.23, +1 and -2. Too many hours or minutes run over.
fn clock(raw: &str, now: &DateTime<Local>) -> Option<DateTime<Local>> {
    let at = |start: NaiveDateTime, hours: i64, minutes: i64| {
        let later = start.checked_add_signed(TimeDelta::try_hours(hours)?)?.checked_add_signed(TimeDelta::try_minutes(minutes)?)?;
        Local.from_local_datetime(&later).earliest().filter(|at| (0..=9999).contains(&at.year()))
    };
    if let Some(hours) = raw.strip_prefix('+') {
        return at(now.naive_local(), digits(hours, 9)?, 0);
    }
    if let Some(hours) = raw.strip_prefix('-') {
        return at(now.naive_local(), -digits(hours, 9)?, 0);
    }
    let (hours, minutes) = raw.split_once(['.', ':']).unwrap_or((raw, "0"));
    let midnight = now.date_naive().and_hms_nano_opt(0, 0, now.second(), now.nanosecond() % 1_000_000_000)?;
    at(midnight, digits(hours, 9)?, digits(minutes, 9)?)
}

/// The patterns of day.js.
fn format(at: &DateTime<Local>, pattern: &str) -> String {
    const TOKENS: [&str; 28] = [
        "YYYY", "YYY", "YY", "Y", "MMMM", "MMM", "MM", "M", "DD", "D", "dddd", "ddd", "dd", "d", "HH", "H", "hh", "h", "a", "A", "mm", "m", "ss", "s", "ZZ",
        "Z", "SSS", "",
    ];
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if let Some((inner, after)) = rest.strip_prefix('[').and_then(|rest| rest.split_once(']')).filter(|(inner, _)| !inner.is_empty()) {
            out.push_str(inner);
            rest = after;
            continue;
        }
        let token = TOKENS.iter().find(|token| rest.starts_with(**token)).copied().unwrap_or_default();
        let named = match token {
            "YYYY" => "%Y",
            "YY" => "%y",
            "MMMM" => "%B",
            "MMM" => "%b",
            "MM" => "%m",
            "M" => "%-m",
            "DD" => "%d",
            "D" => "%-d",
            "dddd" => "%A",
            "ddd" | "dd" => "%a",
            "d" => "%w",
            "HH" => "%H",
            "H" => "%-H",
            "hh" => "%I",
            "h" => "%-I",
            "a" => "%P",
            "A" => "%p",
            "mm" => "%M",
            "m" => "%-M",
            "ss" => "%S",
            "s" => "%-S",
            "SSS" => "%3f",
            "Z" => "%:z",
            // The library gives the offset for these other numbers of Y as well.
            "ZZ" | "YYY" | "Y" => "%z",
            _ => {
                out.push(c);
                rest = rest.get(c.len_utf8()..).unwrap_or_default();
                continue;
            }
        };
        let text = at.format(named).to_string();
        out.push_str(if token == "dd" { text.get(..2).unwrap_or_default() } else { &text });
        rest = rest.get(token.len()..).unwrap_or_default();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with<T>(work: impl FnOnce(&Setting) -> T) -> T {
        let cities = json!({"de": {"b": "Berlin", "hh": "Hamburg"}, "at": {"w": "Wien"}});
        let weekdays = json!({"en": ["u m t w r f s", "su mo tu we th fr sa", "sun mon tue wed thu fri sat"], "de": ["so mo di mi do fr sa"]});
        let now = Local.with_ymd_and_hms(2026, 12, 24, 15, 4, 5).unwrap();
        work(&Setting { language: "en", country: "de", cities: &cities, weekdays: &weekdays, now })
    }

    /// `(template, typed, result)`, as Trovu's own engine answers at 15:04:05 on Thursday, 24 December 2026.
    fn check(cases: &[(&str, &str, &str)]) {
        with(|setting| {
            for (placeholder, typed, expected) in cases {
                let typed: Vec<String> = typed.split(',').map(str::to_owned).collect();
                let template = format!("https://a.example/{placeholder}");
                let prefix = "https://a.example/";
                let filled = fill(&template, &typed, setting).unwrap();
                assert_eq!(filled.strip_prefix(prefix), Some(*expected), "{placeholder} with {typed:?}");
            }
        });
    }

    #[test]
    fn dates_follow_the_original() {
        let date = "<a: {type: date}>";
        let days = [
            ("2", "2027-01-02"),
            ("2.", "2027-01-02"),
            ("24", "2026-12-24"),
            ("25", "2026-12-25"),
            ("31", "2026-12-31"),
            ("22.11", "2027-11-22"),
            ("22.11.", "2027-11-22"),
            ("24.12.", "2026-12-24"),
            ("31.12", "2026-12-31"),
            ("22.11.13", "2013-11-22"),
            ("22.11.63", "1963-11-22"),
            ("22.11.2013", "2013-11-22"),
            ("11/22", "2027-11-22"),
            ("11/22/13", "2013-11-22"),
            ("11/22/2013", "2013-11-22"),
            ("31.2.2020", "2020-03-02"),
            ("+1", "2026-12-25"),
            ("-2", "2026-12-22"),
            ("+10", "2027-01-03"),
            ("mo", "2026-12-28"),
            ("Thu", "2026-12-31"),
            ("do", "do"),
            ("f", "2026-12-25"),
            ("x", "x"),
            ("", ""),
            ("2026-01-01", "2026-01-01"),
            ("99", "2027-03-09"),
            ("00", "2026-12-30"),
            ("31.4", "2027-05-01"),
            ("1.1", "2027-01-01"),
        ];
        check(&days.map(|(typed, expected)| (date, typed, expected)));
        // The original writes "Invalid Date" into the address here.
        check(&[(date, "45.13.2020", "45.13.2020"), (date, "+999999999", "%2B999999999"), (date, "завтра", "%D0%B7%D0%B0%D0%B2%D1%82%D1%80%D0%B0")]);
    }

    #[test]
    fn output_patterns_follow_the_original() {
        check(&[
            ("<a: {type: date, output: 'YY M D'}>", "+1", "26%2012%2025"),
            ("<a: {type: date, output: 'DD.MM.YYYY'}>", "+1", "25.12.2026"),
            ("<a: {type: date, output: 'MMM MMMM'}>", "+1", "Dec%20December"),
            ("<a: {type: date, output: 'd dd ddd dddd'}>", "+1", "5%20Fr%20Fri%20Friday"),
            ("<a: {type: date, output: 'H HH h hh a A'}>", "+1", "15%2015%203%2003%20pm%20PM"),
            ("<a: {type: date, output: 'm mm s ss SSS'}>", "+1", "4%2004%205%2005%20000"),
            ("<a: {type: date, output: '[Tag] D [x'}>", "+1", "Tag%2025%20%5Bx"),
            ("<a: {type: date, output: 'YYYYMMDD'}>", "+1", "20261225"),
            ("<a: {type: date, output: 'Q Do'}>", "+1", "Q%2025o"),
        ]);
    }

    #[test]
    fn times_follow_the_original() {
        let time = "<a: {type: time}>";
        let times = [
            ("11", "11%3A00"),
            ("9", "09%3A00"),
            ("25", "01%3A00"),
            ("11:23", "11%3A23"),
            ("11.5", "11%3A05"),
            ("+1", "16%3A04"),
            ("-20", "19%3A04"),
            ("abc", "15%3A04"),
            ("", "15%3A04"),
            ("11:99", "12%3A39"),
        ];
        check(&times.map(|(typed, expected)| (time, typed, expected)));
        check(&[("<a: {type: time, output: HH}>", "7:30", "07"), ("<a: {type: time, output: 'HH:mm:00'}>", "7:30", "07%3A30%3A00"), (time, "999999999999", "15%3A04")]);
    }

    #[test]
    fn cities_follow_the_original() {
        let city = "<a: {type: city}>";
        let cities = [("b", "Berlin"), ("hh", "Hamburg"), ("at.w", "Wien"), ("at.x", "at.x"), ("B", "B"), ("Rom", "Rom"), ("a.b", "a.b"), (" hh ", "Hamburg")];
        check(&cities.map(|(typed, expected)| (city, typed, expected)));
    }

    #[test]
    fn encodings_follow_the_original() {
        check(&[
            ("<q>", "a b&c/d?e#f'()*!~", "a%20b%26c%2Fd%3Fe%23f'()*!~"),
            ("<q: {encoding: iso-8859-1}>", "Mü ß@*_+-./ €", "M%FC%20%DF@*_+-./%20%u20AC"),
            ("<q: {transform: uppercase}>", "aß", "ASS"),
            ("<q: {transform: lowercase}>", "ÄB", "%C3%A4b"),
            ("<q: {transform: eo-cx}>", "cxGXUxsx Hx", "%C4%89%C4%9C%C5%AC%C5%9D%20%C4%A4"),
            ("{%q}/{%r|encoding=none}", "a b,c", "a%20b/c"),
            ("<b>-<a>-<b>", "1,2", "1-2-1"),
            ("<q: {}>", "z", "z"),
            ("<q: {encoding: none}>", "a&c=/d", "a&c=/d"),
            // Every placeholder starts from what was typed. The original feeds the second one with
            // the result of the first and gets 2013/2013.
            ("<a: {type: date, output: YYYY}>/<a: {type: date, output: MM}>", "22.11.2013", "2013/11"),
        ]);
    }

    #[test]
    fn variables_follow_the_original() {
        with(|setting| {
            for (template, expected) in [
                ("<$language>-<$country>", "en-de"),
                ("<$now: {output: YYYY-MM-DD}>T<$now>", "2026-12-24T15:04"),
                ("{$language}", "en"),
                ("de-<$language> 1", "de-en 1"),
                ("a < b", "a < b"),
            ] {
                assert_eq!(variables(template, setting), expected);
            }
        });
    }

    #[test]
    fn typed_text_cannot_choose_the_host() {
        with(|setting| {
            let filled = |template: &str, typed: &str| fill(template, &[typed.to_owned()], setting);
            assert_eq!(filled("https://<user>.deviantart.com", "ada").as_deref(), Ok("https://ada.deviantart.com/"));
            assert_eq!(filled("https://<query>", "github.com").as_deref(), Ok("https://github.com/"));
            for typed in ["evil.example/", "evil.example#", "a@evil.example", "evil.example:81", "evil.example\\", "", "a b", "%2e", "evil.example?"] {
                assert!(filled("https://<user>.deviantart.com/", typed).is_err(), "{typed}");
                assert!(filled("https://a.example<q: {encoding: none}>", typed).is_err(), "{typed}");
            }
            assert!(filled("<q: {encoding: none}>", "javascript:alert(1)").is_err());
            assert!(filled("javascript:<q: {encoding: none}>", "alert(1)").is_err());
            assert!(filled("file:///<q>", "etc").is_err());
            assert!(fill("https://a.example/<a>/<b>", &["1".into()], setting).unwrap_err().contains("“b”"));
            assert_eq!(filled("https://a.example/<q: {encoding: none}>", "../b").as_deref(), Ok("https://a.example/b"));
        });
    }

    #[test]
    fn strange_templates_do_no_harm() {
        with(|setting| {
            for template in ["https://a.example/<", "https://a.example/<>", "https://a.example/<a: [", "https://a.example/{%", "https://a.example/<a: {type: {b: c}}>", "https://a.example/<Я: {type: date, output: {}}>"] {
                let _ = fill(template, &["1".into()], setting);
            }
            assert_eq!(arguments("https://x/<a: {type: city}>/<b>/<a>/<$language>"), [("a".into(), "city".into()), ("b".into(), String::new())]);
        });
    }
}
