//! Number Formatter: one typed number in four easier forms, written as a language writes it.
//! All rounding works on the typed decimal digits, so nothing is lost to binary fractions.
use crate::shared::{self, ACT, RUN, SEARCH};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Characters.
const LONGEST: usize = 200;
/// Powers of ten beyond this are measuring errors rather than numbers to read.
const MAX_POWER: i64 = 308;
const NBSP: char = '\u{a0}';
const NARROW: char = '\u{202f}';

/// Which numbers take the first form of a unit word.
#[derive(PartialEq)]
enum Plural {
    /// Every number has the same form.
    None,
    /// Only 1: "1 Million", "1,5 Millionen".
    One,
    /// Everything below 2: "1,5 million".
    BelowTwo,
    /// One, a few or a fraction, many.
    Russian,
}

struct Locale {
    id: &'static str,
    name: &'static str,
    group: char,
    decimal: char,
    /// Four digits stay together: 1234, but 12.345.
    long_groups: bool,
    plural: Plural,
    /// Thousand, million, billion, trillion. Empty when the language has no short form.
    short: [&'static str; 4],
    /// The same as words, with their forms between bars.
    long: [&'static str; 4],
}

const ENGLISH: [&str; 4] = ["thousand", "million", "billion", "trillion"];
const GERMAN: [&str; 4] = ["Tausend", "Million|Millionen", "Milliarde|Milliarden", "Billion|Billionen"];
const GERMAN_SHORT: [&str; 4] = ["", "\u{a0}Mio.", "\u{a0}Mrd.", "\u{a0}Bio."];
const SPANISH: [&str; 4] = ["mil", "millón|millones", "mil millones", "billón|billones"];

const fn locale(id: &'static str, name: &'static str, marks: (char, char), plural: Plural, short: [&'static str; 4], long: [&'static str; 4]) -> Locale {
    Locale { id, name, group: marks.0, decimal: marks.1, long_groups: false, plural, short, long }
}

static LOCALES: [Locale; 13] = [
    locale("en-US", "English (United States)", (',', '.'), Plural::None, ["K", "M", "B", "T"], ENGLISH),
    locale("en-GB", "English (United Kingdom)", (',', '.'), Plural::None, ["k", "m", "bn", "tn"], ENGLISH),
    locale("de-DE", "German (Germany)", ('.', ','), Plural::One, GERMAN_SHORT, GERMAN),
    locale("de-CH", "German (Switzerland)", ('\'', '.'), Plural::One, GERMAN_SHORT, GERMAN),
    locale(
        "fr-FR",
        "French (France)",
        (NARROW, ','),
        Plural::BelowTwo,
        ["\u{a0}k", "\u{a0}M", "\u{a0}Md", "\u{a0}Bn"],
        ["millier|mille", "million|millions", "milliard|milliards", "billion|billions"],
    ),
    Locale {
        long_groups: true,
        ..locale(
            "it-IT",
            "Italian (Italy)",
            ('.', ','),
            Plural::One,
            ["K", "\u{a0}Mln", "\u{a0}Mld", "\u{a0}Bln"],
            ["mila", "milione|milioni", "miliardo|miliardi", "mille miliardi|mila miliardi"],
        )
    },
    Locale {
        long_groups: true,
        ..locale("es-ES", "Spanish (Spain)", ('.', ','), Plural::One, ["\u{a0}mil", "\u{a0}M", "\u{a0}mil\u{a0}M", "\u{a0}B"], SPANISH)
    },
    locale("es-MX", "Spanish (Mexico)", (',', '.'), Plural::One, ["\u{a0}k", "\u{a0}M", "\u{a0}mil\u{a0}M", "\u{a0}B"], SPANISH),
    locale(
        "ru-RU",
        "Russian (Russia)",
        (NBSP, ','),
        Plural::Russian,
        ["\u{a0}тыс.", "\u{a0}млн", "\u{a0}млрд", "\u{a0}трлн"],
        [
            "тысяча|тысячи|тысяч",
            "миллион|миллиона|миллионов",
            "миллиард|миллиарда|миллиардов",
            "триллион|триллиона|триллионов",
        ],
    ),
    locale(
        "kk-KZ",
        "Kazakh (Kazakhstan)",
        (NBSP, ','),
        Plural::None,
        ["\u{a0}мың", "\u{a0}млн", "\u{a0}млрд", "\u{a0}трлн"],
        ["мың", "миллион", "миллиард", "триллион"],
    ),
    locale(
        "pt-BR",
        "Portuguese (Brazil)",
        ('.', ','),
        Plural::BelowTwo,
        ["\u{a0}mil", "\u{a0}mi", "\u{a0}bi", "\u{a0}tri"],
        ["mil", "milhão|milhões", "bilhão|bilhões", "trilhão|trilhões"],
    ),
    locale(
        "tr-TR",
        "Turkish (Türkiye)",
        ('.', ','),
        Plural::None,
        ["\u{a0}B", "\u{a0}Mn", "\u{a0}Mr", "\u{a0}Tn"],
        ["bin", "milyon", "milyar", "trilyon"],
    ),
    locale(
        "nl-NL",
        "Dutch (Netherlands)",
        ('.', ','),
        Plural::None,
        ["K", "\u{a0}mln.", "\u{a0}mld.", "\u{a0}bln."],
        ["duizend", "miljoen", "miljard", "biljoen"],
    ),
];

/// 0.d₁d₂d₃… × 10^point. Zero has no digits.
#[derive(Clone, Debug, PartialEq)]
struct Number {
    negative: bool,
    digits: Vec<u8>,
    point: i64,
}

impl Number {
    fn new(negative: bool, digits: &[u8], point: i64) -> Self {
        let zeros = digits.iter().take_while(|d| **d == 0).count();
        let end = digits.iter().rposition(|d| *d != 0).map_or(zeros, |last| last + 1);
        let digits = digits.get(zeros..end).unwrap_or_default().to_vec();
        match digits.is_empty() {
            true => Self { negative: false, digits, point: 0 },
            false => Self { negative, digits, point: point - zeros as i64 },
        }
    }

    /// Divided by ten to the power of `places`.
    fn shift(&self, places: i64) -> Self {
        Self { point: if self.digits.is_empty() { 0 } else { self.point - places }, ..self.clone() }
    }

    /// Rounded half away from zero to a number of digits after the point.
    fn round(&self, fraction: i64) -> Self {
        let Ok(keep) = usize::try_from(self.point + fraction) else {
            return Self::new(false, &[], 0);
        };
        let Some(next) = self.digits.get(keep) else {
            return self.clone();
        };
        // The leading zero takes a carry out of the first digit.
        let mut digits = vec![0];
        digits.extend(self.digits.iter().take(keep));
        if *next >= 5 {
            for digit in digits.iter_mut().rev() {
                *digit = (*digit + 1) % 10;
                if *digit != 0 {
                    break;
                }
            }
        }
        Self::new(self.negative, &digits, self.point + 1)
    }

    /// Digits after the point: `detail`, but a small number keeps its first digits as well.
    fn fraction(&self, detail: i64) -> i64 {
        if self.digits.is_empty() || self.point > 0 { detail } else { (detail.max(1) - self.point).min(20) }
    }

    fn write(&self, locale: &Locale, long_groups: bool) -> String {
        let digit = |place: i64| usize::try_from(place).ok().and_then(|n| self.digits.get(n)).map_or('0', |d| char::from(b'0' + d));
        let mut out = String::from(if self.negative { "-" } else { "" });
        let whole = self.point.max(1);
        let grouped = whole >= if long_groups { 5 } else { 4 };
        for place in 0..whole {
            if grouped && place > 0 && (whole - place) % 3 == 0 {
                out.push(locale.group);
            }
            out.push(digit(self.point - whole + place));
        }
        let last = self.digits.len() as i64;
        if last > self.point {
            out.push(locale.decimal);
            out.extend((self.point..last).map(digit));
        }
        out
    }
}

/// Splits "1.234.567" into its digits when the groups are regular and use one mark.
fn ungroup(text: &str) -> Option<String> {
    let Some(mark) = text.chars().find(|c| !c.is_ascii_digit()) else {
        return Some(text.to_owned());
    };
    let groups: Vec<&str> = text.split(mark).collect();
    let (first, rest) = groups.split_first()?;
    let digits = |group: &&str| group.bytes().all(|b| b.is_ascii_digit());
    let regular = (1..=3).contains(&first.len()) && rest.iter().all(|group| group.len() == 3) && groups.iter().all(digits);
    (regular && ".,' ".contains(mark)).then(|| groups.concat())
}

/// Finds the decimal mark: the whole part and the fraction.
fn split<'a>(text: &'a str, locale: &Locale) -> Option<(&'a str, &'a str)> {
    let at = match (text.rfind('.'), text.rfind(',')) {
        (Some(dot), Some(comma)) => Some(dot.max(comma)),
        (None, None) => None,
        (Some(at), None) | (None, Some(at)) => {
            let mark = if text[at..].starts_with('.') { '.' } else { ',' };
            let several = text.matches(mark).count() > 1;
            let grouping = mark != locale.decimal && (several || (mark == locale.group && ungroup(text).is_some()));
            (!grouping).then_some(at)
        }
    };
    let Some(at) = at else {
        return Some((text, ""));
    };
    let (whole, fraction) = (&text[..at], &text[at + 1..]);
    // The decimal mark stands once.
    (!whole.contains(&text[at..=at])).then_some((whole, fraction))
}

fn parse(text: &str, locale: &Locale) -> Result<Number, String> {
    // A cut number would be a different number.
    if text.chars().count() > LONGEST {
        return Err(format!("Up to {LONGEST} characters can be read"));
    }
    let unclear = || format!("Type a number such as {}", Number::new(false, &[1, 2, 3, 4, 5, 6, 7], 5).write(locale, true));
    let text: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '’' => '\'',
            '−' => '-',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    let (body, power) = match text.split_once(['e', 'E']) {
        Some((body, power)) => {
            let digits = power.strip_prefix(['+', '-']).unwrap_or(power);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(unclear());
            }
            // More digits than fit are out of range in any case.
            (body, power.parse::<i32>().map_or(i64::from(i32::MAX), i64::from))
        }
        None => (text.as_str(), 0),
    };
    let unsigned = body.strip_prefix(['+', '-']).unwrap_or(body).trim();
    let (whole, fraction) = split(unsigned, locale).ok_or_else(unclear)?;
    let whole = if whole.is_empty() { String::new() } else { ungroup(whole).ok_or_else(unclear)? };
    if (whole.is_empty() && fraction.is_empty()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(unclear());
    }
    let digits: Vec<u8> = whole.bytes().chain(fraction.bytes()).map(|b| b - b'0').collect();
    let number = Number::new(body.starts_with('-'), &digits, whole.len() as i64 + power);
    if !number.digits.is_empty() && (number.point - 1).abs() > MAX_POWER {
        return Err(format!("Powers of ten from -{MAX_POWER} to {MAX_POWER} can be shown"));
    }
    Ok(number)
}

/// A unit word in the form that the shown number needs.
fn word(locale: &Locale, unit: usize, number: &Number) -> &'static str {
    let forms: Vec<&str> = locale.long[unit].split('|').collect();
    let whole = number.point <= 0 || number.digits.len() as i64 <= number.point;
    let one = number.digits == [1] && number.point == 1;
    let form = match locale.plural {
        Plural::None => 0,
        Plural::One => usize::from(!one),
        Plural::BelowTwo => usize::from(!(number.point < 1 || (number.point == 1 && number.digits.first() == Some(&1)))),
        Plural::Russian => {
            let digit = |back: i64| usize::try_from(number.point - back).ok().and_then(|n| number.digits.get(n)).copied().unwrap_or(0);
            match (digit(2), digit(1)) {
                _ if !whole || number.point < 1 => 1,
                (1, _) => 2,
                (_, 1) => 0,
                (_, 2..=4) => 1,
                _ => 2,
            }
        }
    };
    forms.get(form).or(forms.last()).copied().unwrap_or_default()
}

fn compact(number: &Number, locale: &Locale, long: bool, detail: i64) -> String {
    let fraction = number.fraction(detail);
    let scaled = |unit: i64| number.shift(3 * unit).round(fraction);
    // German has no short form for thousands and writes them out.
    if !long && locale.short[0].is_empty() && number.point <= 6 {
        return number.round(fraction).write(locale, true);
    }
    let mut unit = ((number.point - 1).max(0) / 3).min(4);
    // Rounding can reach the next unit: 999,999 is 1M.
    if unit < 4 && scaled(unit).point > 3 {
        unit += 1;
    }
    let Ok(place) = usize::try_from(unit - 1) else {
        return scaled(0).write(locale, true);
    };
    let shown = scaled(unit);
    if long {
        let one = shown.digits == [1] && shown.point == 1;
        // French and Italian say "mille" without a number.
        if unit == 1 && one && (locale.id == "it-IT" || (locale.id == "fr-FR" && !shown.negative)) {
            return if shown.negative { "-mille" } else { "mille" }.into();
        }
        return format!("{} {}", shown.write(locale, true), word(locale, place, &shown));
    }
    match locale.short[place] {
        // Spanish counts up to 9999 million.
        "\u{a0}mil\u{a0}M" if shown.point == 1 => number.shift(6).round(fraction).write(locale, true) + "\u{a0}M",
        name => shown.write(locale, true) + name,
    }
}

fn scientific(number: &Number, locale: &Locale, detail: i64) -> String {
    let power = if number.digits.is_empty() { 0 } else { number.point - 1 };
    let shown = number.shift(power).round(detail);
    // 9.999 rounds to 10, which is 1 with the next power.
    let carry = (shown.point - 1).max(0);
    format!("{}E{}", shown.shift(carry).write(locale, true), power + carry)
}

/// The locale to use, and the system's own when that one is not in the list.
fn choose(choice: &str, system: Option<String>) -> (&'static Locale, Option<String>) {
    let find = |id: &str| LOCALES.iter().find(|l| l.id.eq_ignore_ascii_case(id));
    if let Some(locale) = find(choice) {
        return (locale, None);
    }
    let system = system.unwrap_or_default().replace('_', "-");
    if let Some(locale) = find(&system) {
        return (locale, None);
    }
    let mut parts = system.split('-');
    let language = parts.next().unwrap_or_default().to_lowercase();
    // These write 1,234.5 as Mexico does.
    let american = parts.any(|region| ["419", "US", "PR", "GT", "HN", "NI", "SV", "PA", "DO"].contains(&region));
    let same = match language.as_str() {
        "es" if american => find("es-MX"),
        "" => None,
        language => LOCALES.iter().find(|l| l.id.split('-').next() == Some(language)),
    };
    (same.unwrap_or(&LOCALES[0]), Some(system).filter(|system| !system.is_empty()))
}

fn forms(number: &Number, locale: &Locale, detail: i64) -> [(&'static str, &'static str, String); 4] {
    let grouped = number.round(number.fraction(detail)).write(locale, locale.long_groups);
    [
        ("grouped", "Grouped Digits", grouped),
        ("compact-short", "Compact Short", compact(number, locale, false, detail)),
        ("compact-long", "Compact Long", compact(number, locale, true, detail)),
        ("scientific", "Scientific", scientific(number, locale, detail)),
    ]
}

fn draw(payload: &Value, state: &mut Value) -> Value {
    let choice = shared::preference(payload, "locale");
    let detail = shared::preference(payload, "decimalDetail").parse().ok().filter(|n| (0..=6).contains(n)).unwrap_or(2);
    let (locale, missing) = choose(choice, sys_locale::get_locale());
    let mut used = format!("Written as in {}", locale.name);
    if let Some(system) = missing {
        used.push_str(&format!(", the closest to your system's {}", ui::clean_line(&system, 40)));
    }
    let text = ui::text(state, "text").to_owned();
    let mut view = View::default();
    let settings = view.action("Open Settings", "settings", Value::Null);
    let empty = |title: &str, hint: &str| ui::empty("List.EmptyView", title, hint, std::slice::from_ref(&settings));
    let child = if text.trim().is_empty() {
        empty("Type a number", &used)
    } else {
        match parse(&text, locale) {
            Err(problem) => empty(&problem, &used),
            Ok(number) => {
                let rows = forms(&number, locale, detail).into_iter().map(|(id, label, value)| {
                    let copy = view.action(&format!("Copy {label}"), "copy", value.as_str());
                    ui::list_item(id, &value, label, None, vec![copy, settings.clone()])
                });
                ui::section(&used, rows.collect())
            }
        }
    };
    let props = json!({
        "searchText": text,
        "searchBarPlaceholder": "Type or paste a number",
        "filtering": false,
        "__hasServerSearch": true,
    });
    view.finish(state, "Format Number", ui::node("List", props, vec![child]))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        RUN | SEARCH => {
            *state = json!({"text": ui::bounded(ui::text(payload, "searchText"), 4 * (LONGEST + 1))});
            Ok(draw(payload, state))
        }
        ACT => match ui::route(state, payload) {
            Some((verb, data)) if verb == "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Number copied").await,
            Some(_) => shared::open_settings(ctx).await,
            None => Ok(draw(payload, state)),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_id(id: &str) -> &'static Locale {
        choose(id, None).0
    }

    /// The four forms with visible marks for the two kinds of fixed space.
    fn written(id: &str, text: &str, detail: i64) -> [String; 4] {
        let number = parse(text, by_id("en-US")).unwrap();
        forms(&number, by_id(id), detail).map(|(_, _, value)| value.replace(NBSP, "~").replace(NARROW, "^"))
    }

    #[test]
    fn numbers_are_written_as_each_language_does() {
        // The expected texts come from the Intl.NumberFormat of Node.js.
        for (id, text, detail, expected) in [
            ("en-US", "999999", 2, ["999,999", "1M", "1 million", "1E6"]),
            ("en-US", "1.005", 2, ["1.01", "1.01", "1.01", "1.01E0"]),
            ("en-US", "0", 2, ["0", "0", "0", "0E0"]),
            ("en-US", "-0.000123456", 2, ["-0.00012", "-0.00012", "-0.00012", "-1.23E-4"]),
            ("en-GB", "1500000000", 0, ["1,500,000,000", "2bn", "2 billion", "2E9"]),
            ("de-DE", "1234", 0, ["1.234", "1234", "1 Tausend", "1E3"]),
            ("de-DE", "999.999", 2, ["1.000", "1000", "1 Tausend", "1E3"]),
            ("de-DE", "999999", 0, ["999.999", "999.999", "1 Million", "1E6"]),
            ("de-DE", "1500000", 2, ["1.500.000", "1,5~Mio.", "1,5 Millionen", "1,5E6"]),
            ("de-CH", "-12345.5", 2, ["-12'345.5", "-12'345.5", "-12.35 Tausend", "-1.23E4"]),
            ("fr-FR", "1000", 2, ["1^000", "1~k", "mille", "1E3"]),
            ("fr-FR", "1500", 2, ["1^500", "1,5~k", "1,5 millier", "1,5E3"]),
            ("it-IT", "1000000000000", 2, ["1.000.000.000.000", "1~Bln", "1 mille miliardi", "1E12"]),
            ("it-IT", "2000", 2, ["2000", "2K", "2 mila", "2E3"]),
            ("es-ES", "1500000000", 2, ["1.500.000.000", "1500~M", "1,5 mil millones", "1,5E9"]),
            ("es-ES", "9999999999", 2, ["9.999.999.999", "10~mil~M", "10 mil millones", "1E10"]),
            ("ru-RU", "21000000", 2, ["21~000~000", "21~млн", "21 миллион", "2,1E7"]),
            ("ru-RU", "11000", 2, ["11~000", "11~тыс.", "11 тысяч", "1,1E4"]),
            ("ru-RU", "1500", 2, ["1~500", "1,5~тыс.", "1,5 тысячи", "1,5E3"]),
            ("pt-BR", "2000000", 2, ["2.000.000", "2~mi", "2 milhões", "2E6"]),
        ] {
            assert_eq!(written(id, text, detail), expected, "{id} {text}");
        }
    }

    #[test]
    fn typed_numbers_are_read_by_the_marks_they_use() {
        let read = |text: &str, id: &str| parse(text, by_id(id)).map(|n| n.write(&LOCALES[0], false));
        for (text, id, expected) in [
            ("1,234.5", "de-DE", "1,234.5"),
            ("1.234,5", "en-US", "1,234.5"),
            ("1.234", "de-DE", "1,234"),
            ("1.234", "en-US", "1.234"),
            ("1,234", "en-US", "1,234"),
            ("1,5", "en-US", "1.5"),
            ("1.5", "de-DE", "1.5"),
            ("1.234.567", "en-US", ""),
            ("1.234.567", "de-DE", "1,234,567"),
            ("1,234,567", "de-DE", ""),
            ("1 234 567,5", "ru-RU", "1,234,567.5"),
            ("1\u{202f}234", "fr-FR", "1,234"),
            ("12’345.5", "de-CH", "12,345.5"),
            (" -.5 ", "en-US", "-0.5"),
            ("+5.", "en-US", "5"),
            ("−12e3", "en-US", "-12,000"),
            ("1.5E-3", "en-US", "0.0015"),
            ("-0", "en-US", "0"),
            ("123456789012345678901234567890", "en-US", "123,456,789,012,345,678,901,234,567,890"),
        ] {
            assert_eq!(read(text, id).unwrap_or_default(), expected, "{text} {id}");
        }
        for bad in ["", "-", ".", "1,23,456.5", "12 34", "1.2.3", "1e", "1e1.5", "--1", "0x1F", "NaN", "٣", "5 👋", "1'234 567", "e5"] {
            assert!(read(bad, "en-US").is_err(), "{bad}");
        }
        for far in ["1e309", "1e-309", "1e99999999999", "1e-99999999999"] {
            assert!(read(far, "en-US").unwrap_err().contains("308"), "{far}");
        }
        assert_eq!(read("0e99999999999", "en-US").unwrap(), "0");
    }

    #[test]
    fn the_system_language_picks_the_closest_locale() {
        let pick = |system: &str| {
            let (locale, missing) = choose("system", Some(system.into()));
            (locale.id, missing.is_some())
        };
        assert_eq!(pick("ru-RU"), ("ru-RU", false));
        assert_eq!(pick("de_AT"), ("de-DE", true));
        assert_eq!(pick("es-419"), ("es-MX", true));
        assert_eq!(pick("es-AR"), ("es-ES", true));
        assert_eq!(pick("ja-JP"), ("en-US", true));
        assert_eq!(pick(""), ("en-US", false));
        assert_eq!(choose("it-IT", Some("ru-RU".into())).0.id, "it-IT");
    }
}
