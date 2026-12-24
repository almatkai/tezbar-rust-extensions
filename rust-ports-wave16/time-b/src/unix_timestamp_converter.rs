//! Unix Timestamp Converter: timestamps to dates in five countries, and back.
use crate::{
    clock::{self, Now},
    kit,
};
use chrono::{DateTime, Datelike, NaiveDate, SecondsFormat, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const COUNTRIES: [(&str, &str, Tz); 5] = [
    ("japan", "Japan", Tz::Asia__Tokyo),
    ("new_york", "USA (New York)", Tz::America__New_York),
    ("los_angeles", "USA (Los Angeles)", Tz::America__Los_Angeles),
    ("korea", "Korea", Tz::Asia__Seoul),
    ("thailand", "Thailand", Tz::Asia__Bangkok),
];
const FORMATS: [(&str, &str); 5] = [
    ("japanese_format", "Japanese Format"),
    ("korean_format", "Korean Format"),
    ("thai_format", "Thai Format"),
    ("iso_format", "ISO Format"),
    ("us_format", "US Format"),
];
const PARTS: [(&str, &str, i64, i64); 6] = [
    ("year", "Year", 1, 9999),
    ("month", "Month", 1, 12),
    ("day", "Day", 1, 31),
    ("hour", "Hour", 0, 23),
    ("minute", "Minute", 0, 59),
    ("second", "Second", 0, 59),
];

type Errors = HashMap<&'static str, String>;

fn country(id: &str) -> (&'static str, &'static str, Tz) {
    COUNTRIES.into_iter().find(|(known, ..)| *known == id).unwrap_or(COUNTRIES[0])
}

/// The short name of the zone at that moment. Bangkok has none in the zone data.
fn zone_name(at: DateTime<Tz>) -> String {
    if at.timezone() == Tz::Asia__Bangkok {
        return "ICT".into();
    }
    at.format("%Z").to_string()
}

fn show(at: DateTime<Tz>, format: &str) -> String {
    let day = |names: [&'static str; 7]| names[at.weekday().num_days_from_sunday() as usize];
    match format {
        "korean_format" => {
            let day = day(["일", "월", "화", "수", "목", "금", "토"]);
            format!("{}({day}) {}", at.format("%Y. %m. %d. "), at.format("%H:%M:%S"))
        }
        "thai_format" => {
            let day = day(["อาทิตย์", "จันทร์", "อังคาร", "พุธ", "พฤหัส", "ศุกร์", "เสาร์"]);
            // The Buddhist calendar is 543 years ahead.
            format!("{day} {}/{} {}", at.format("%d/%m"), at.year() + 543, at.format("%H:%M:%S"))
        }
        "iso_format" => at.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true),
        "us_format" => at.format("%a, %m/%d/%Y, %I:%M:%S %p").to_string(),
        _ => {
            let day = day(["日", "月", "火", "水", "木", "金", "土"]);
            format!("{}({day}) {}", at.format("%Y/%m/%d"), at.format("%H:%M:%S"))
        }
    }
}

/// Seconds, or milliseconds when the number is too large for a date near our time.
fn parse(text: &str) -> Result<DateTime<Utc>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter a Unix timestamp".into());
    }
    let plain = text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.'));
    let number = text.parse::<f64>().ok().filter(|_| plain).ok_or("Enter a number such as 1713945600")?;
    let millis = if number.abs() >= 1e11 { number } else { number * 1000.0 };
    let date = (millis.abs() < 3e14).then(|| DateTime::from_timestamp_millis(millis.round() as i64)).flatten();
    date.filter(|date| (1..=9999).contains(&date.year())).ok_or_else(|| "This number is outside the range of dates".into())
}

fn convert(state: &mut Value, payload: &Value, result: &str, errors: &Errors) -> Value {
    let mut view = View::default();
    let submit = view.submit("Convert and Copy", "convert", Value::Null);
    let time = kit::field("Form.TextField", "unixTime", "Unix Timestamp", &kit::typed(payload, "unixTime"), "1713945600");
    let countries = COUNTRIES.map(|(id, name, _)| (id, name));
    let fields = vec![
        ui::node("Form.Description", json!({"title": "Converted Time", "text": result}), vec![]),
        ui::node("Form.Separator", json!({}), vec![]),
        kit::with_error(time, errors.get("unixTime")),
        kit::choice("country", "Country", country(&kit::typed(payload, "country")).0, &countries),
        kit::choice("format", "Display Format", chosen_format(payload), &FORMATS),
    ];
    view.finish(state, "Convert Timestamp", ui::node("Form", json!({"actionIds": [submit]}), fields))
}

fn chosen_format(payload: &Value) -> &'static str {
    let typed = kit::typed(payload, "format");
    FORMATS.iter().find(|(id, _)| *id == typed).unwrap_or(&FORMATS[0]).0
}

fn generate(state: &mut Value, payload: &Value, result: &str, errors: &Errors) -> Value {
    let mut view = View::default();
    let submit = view.submit("Convert and Copy", "generate", Value::Null);
    let first = payload["formValues"].is_null();
    let (id, _, zone) = country(&kit::typed(payload, "country"));
    let now = Now::read().utc.with_timezone(&zone);
    let present = now.format("%Y %-m %-d %-H %-M %-S").to_string();
    let countries = COUNTRIES.map(|(id, name, _)| (id, name));
    let mut fields = vec![
        ui::node("Form.Description", json!({"title": "Result", "text": result}), vec![]),
        ui::node("Form.Separator", json!({}), vec![]),
        kit::choice("country", "Country", id, &countries),
    ];
    for ((id, title, ..), present) in PARTS.iter().zip(present.split(' ')) {
        let value = if first { present.to_owned() } else { kit::typed(payload, id) };
        fields.push(kit::with_error(kit::field("Form.TextField", id, title, &value, present), errors.get(id)));
    }
    view.finish(state, "Generate Timestamp", ui::node("Form", json!({"actionIds": [submit]}), fields))
}

/// The six typed numbers as a moment in that zone.
fn assemble(payload: &Value, zone: Tz) -> Result<DateTime<Tz>, Errors> {
    let mut errors = Errors::new();
    let numbers = PARTS.map(|(id, _, low, high)| {
        let typed = kit::typed(payload, id);
        let number = typed.parse::<i64>().ok().filter(|number| (low..=high).contains(number));
        if number.is_none() {
            errors.insert(id, format!("Enter a number from {low} to {high}"));
        }
        number.unwrap_or(1) as u32
    });
    if !errors.is_empty() {
        return Err(errors);
    }
    let [year, month, day, hour, minute, second] = numbers;
    let wall = NaiveDate::from_ymd_opt(year as i32, month, day).and_then(|date| date.and_hms_opt(hour, minute, second));
    wall.map(|wall| clock::at(zone, wall)).ok_or_else(|| {
        Errors::from([("day", "This month has fewer days".to_owned())])
    })
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let none = Errors::new();
    let (verb, _) = if op == "extension:invoke-action" { ui::route(state, payload).unwrap_or_default() } else { Default::default() };
    let (_, name, zone) = country(&kit::typed(payload, "country"));
    match (op, verb.as_str(), command) {
        (_, "convert", _) => match parse(&kit::typed(payload, "unixTime")) {
            Ok(utc) => {
                let at = utc.with_timezone(&zone);
                let format = chosen_format(payload);
                let text = show(at, format);
                let zone = if format == "iso_format" { "UTC".into() } else { zone_name(at) };
                let result = format!("{name} ({zone}): {text}");
                Ok(kit::copied(ctx, &text, convert(state, payload, &result, &none), "Date copied").await)
            }
            Err(error) => Ok(convert(state, payload, "Nothing converted yet", &Errors::from([("unixTime", error)]))),
        },
        (_, "generate", _) => match assemble(payload, zone) {
            Ok(at) => {
                let text = at.timestamp().to_string();
                let result = format!("{name} {} ({}) is {text}", at.format("%Y/%m/%d %H:%M:%S"), zone_name(at));
                Ok(kit::copied(ctx, &text, generate(state, payload, &result, &none), "Unix timestamp copied").await)
            }
            Err(errors) => Ok(generate(state, payload, "Nothing converted yet", &errors)),
        },
        ("extension:run-command" | "extension:invoke-action", _, "generate-timestamp") => {
            Ok(generate(state, payload, "Enter a date and a time, then press Enter", &none))
        }
        ("extension:run-command" | "extension:invoke-action", ..) => {
            Ok(convert(state, payload, "Enter a Unix timestamp, then press Enter", &none))
        }
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_seconds_or_milliseconds() {
        let shown = |text: &str| parse(text).map(|at| show(at.with_timezone(&Tz::UTC), "iso_format"));
        for (text, expected) in [
            ("1746277353", "2025-05-03T13:02:33.000Z"),
            ("1746277353123", "2025-05-03T13:02:33.123Z"),
            ("1746277353.5", "2025-05-03T13:02:33.500Z"),
            ("0", "1970-01-01T00:00:00.000Z"),
            ("-86400", "1969-12-31T00:00:00.000Z"),
        ] {
            assert_eq!(shown(text).as_deref(), Ok(expected), "{text}");
        }
        for bad in ["", "abc", "1e9", "inf", "NaN", "1-2", "٣", "99999999999999999999", "."] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_format_is_written_as_in_its_country() {
        let utc = parse("1746277353").unwrap();
        for (format, zone, expected) in [
            ("japanese_format", Tz::Asia__Tokyo, "2025/05/03(土) 22:02:33"),
            ("korean_format", Tz::Asia__Seoul, "2025. 05. 03. (토) 22:02:33"),
            ("thai_format", Tz::Asia__Bangkok, "เสาร์ 03/05/2568 20:02:33"),
            ("iso_format", Tz::Asia__Tokyo, "2025-05-03T13:02:33.000Z"),
            ("us_format", Tz::America__New_York, "Sat, 05/03/2025, 09:02:33 AM"),
        ] {
            assert_eq!(show(utc.with_timezone(&zone), format), expected);
        }
        assert_eq!(zone_name(utc.with_timezone(&Tz::America__New_York)), "EDT");
        assert_eq!(zone_name(utc.with_timezone(&Tz::Asia__Bangkok)), "ICT");
    }

    #[test]
    fn dates_follow_summer_time() {
        let form = |day: &str, month: &str| {
            json!({"formValues": {"year": "2025", "month": month, "day": day, "hour": "9", "minute": "2", "second": "33"}})
        };
        let stamp = |day: &str, month: &str| assemble(&form(day, month), Tz::America__New_York).map(|at| at.timestamp());
        assert_eq!(stamp("3", "5"), Ok(1_746_277_353));
        assert_eq!(stamp("3", "1"), Ok(1_735_912_953));
        assert_eq!(stamp("30", "2").unwrap_err().keys().copied().collect::<Vec<_>>(), ["day"]);
        assert_eq!(stamp("x", "13").unwrap_err().len(), 2);
    }
}
