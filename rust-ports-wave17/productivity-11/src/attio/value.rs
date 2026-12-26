//! The values of records: showing them, and turning what is typed into what Attio takes.
use crate::kit::{self, array, text};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const NOTHING: &str = "—";
/// Date and time in forms.
const MINUTES: &str = "%Y-%m-%d %H:%M";

/// The start of an id, for things whose name is not known.
pub fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

fn or_nothing(text: &str) -> String {
    let text = kit::line(text);
    if text.is_empty() { NOTHING.into() } else { text }
}

/// What ids stand for.
#[derive(Default)]
pub struct Names {
    pub members: BTreeMap<String, String>,
    pub records: BTreeMap<String, String>,
}

impl Names {
    /// From what a screen keeps.
    pub fn of(screen: &Value) -> Self {
        let map = |value: &Value| value.as_object().into_iter().flatten().filter_map(|(id, name)| Some((id.clone(), name.as_str()?.to_owned()))).collect();
        Self { members: map(&screen["members"]), records: map(&screen["titles"]) }
    }

    pub fn member(&self, id: &str) -> String {
        self.members.get(id).cloned().unwrap_or_else(|| short(id))
    }
}

/// `$1,234.50`, `¥1,200`, `CHF 12.00`
pub fn money(value: f64, code: &str) -> String {
    let sign = match code {
        "" => return value.to_string(),
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        "KRW" => "₩",
        "INR" => "₹",
        "CNY" => "CN¥",
        "CAD" => "CA$",
        "AUD" => "A$",
        "NZD" => "NZ$",
        "HKD" => "HK$",
        "MXN" => "MX$",
        "BRL" => "R$",
        "ILS" => "₪",
        "VND" => "₫",
        "PHP" => "₱",
        "TWD" => "NT$",
        _ => "",
    };
    let digits = if matches!(code, "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "PYG" | "UGX" | "XAF" | "XOF" | "XPF") { 0 } else { 2 };
    let plain = format!("{:.digits$}", value.abs());
    let (whole, rest) = plain.split_once('.').map_or((plain.as_str(), String::new()), |(whole, rest)| (whole, format!(".{rest}")));
    let mut grouped = String::new();
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let minus = if value < 0.0 { "-" } else { "" };
    if sign.is_empty() { format!("{minus}{code} {grouped}{rest}") } else { format!("{minus}{sign}{grouped}{rest}") }
}

/// One value as text.
pub fn show(value: &Value, names: &Names) -> String {
    let named = |inner: &Value| inner["title"].as_str().map(kit::line).or_else(|| inner.as_str().map(short)).unwrap_or_else(|| NOTHING.into());
    match text(value, "attribute_type") {
        "number" | "rating" => value["value"].as_f64().map_or(NOTHING.into(), |n| n.to_string()),
        "checkbox" => if value["value"] == true { "Yes" } else { "No" }.into(),
        "currency" => value["currency_value"].as_f64().map_or(NOTHING.into(), |n| money(n, &kit::line(text(value, "currency_code")))),
        "domain" => or_nothing(text(value, "domain")),
        "email-address" => or_nothing(text(value, "email_address")),
        "phone-number" => or_nothing(text(value, "phone_number")),
        "personal-name" => or_nothing(text(value, "full_name")),
        "location" => {
            let parts: Vec<&str> = ["line_1", "locality", "region", "country_code"].iter().map(|name| text(value, name)).filter(|part| !part.is_empty()).collect();
            or_nothing(&parts.join(", "))
        }
        "interaction" => or_nothing(&moment(text(value, "interacted_at"), Local::now())),
        "timestamp" => or_nothing(&moment(text(value, "value"), Local::now())),
        "date" => or_nothing(&day(text(value, "value"))),
        "record-reference" => {
            let id = text(value, "target_record_id");
            names.records.get(id).cloned().unwrap_or_else(|| format!("{} · {}", kit::line(text(value, "target_object")), short(id)))
        }
        "actor-reference" => match text(value, "referenced_actor_id") {
            "" => NOTHING.into(),
            id => names.member(id),
        },
        "status" => named(&value["status"]),
        "select" => named(&value["option"]),
        _ => or_nothing(text(value, "value")),
    }
}

/// All values of an attribute.
pub fn all(values: &Value, names: &Names) -> String {
    let shown: Vec<String> = array(values).iter().map(|value| show(value, names)).collect();
    if shown.is_empty() { NOTHING.into() } else { shown.join(", ") }
}

/// `5 minutes ago`, `in 3 hours`, `24 Dec`, or with the year when it is more than one away.
pub fn moment(raw: &str, now: DateTime<Local>) -> String {
    let Some(at) = kit::moment(raw) else { return raw.to_owned() };
    let past = at <= now;
    let minutes = now.signed_duration_since(at).num_minutes().abs();
    let near = match minutes {
        0 => return "just now".into(),
        1..=59 => kit::count(usize::try_from(minutes).unwrap_or(0), "minute"),
        60..=2879 => kit::count(usize::try_from((minutes + 30) / 60).unwrap_or(0), "hour"),
        2880..=525_599 => return at.format("%-d %b").to_string(),
        _ => return at.format("%-d %b %Y").to_string(),
    };
    if past { format!("{near} ago") } else { format!("in {near}") }
}

/// A day without a time.
pub fn day(raw: &str) -> String {
    raw.get(..10).and_then(|day| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()).map_or_else(|| raw.to_owned(), |day| day.format("%-d %b %Y").to_string())
}

/// The name of a record: what its kind is known by, or the first thing that can serve as a name.
pub fn title(record: &Value, object: &str) -> String {
    let names = Names::default();
    let values = &record["values"];
    let standard = matches!(object, "people" | "companies" | "deals");
    let filled = |list: &Value| !array(list).is_empty();
    if standard && filled(&values["name"]) {
        return all(&values["name"], &names);
    }
    let first = |kind: &str| {
        let lists = values.as_object().into_iter().flatten();
        lists.map(|(_, list)| &list[0]).find(|value| value["attribute_type"] == kind).map(|value| show(value, &names)).filter(|shown| shown != NOTHING)
    };
    let name = || filled(&values["name"]).then(|| all(&values["name"], &names));
    first("personal-name").or_else(name).or_else(|| first("text")).or_else(|| first("domain")).unwrap_or_else(|| short(text(record, "id")))
}

pub fn subtitle(record: &Value, object: &str) -> String {
    let slug = match object {
        "people" => "email_addresses",
        "companies" => "domains",
        "deals" => "stage",
        _ => return String::new(),
    };
    let values = &record["values"][slug];
    if array(values).is_empty() { String::new() } else { all(values, &Names::default()) }
}

/// The records that a record points to: object and id, each once.
pub fn links(record: &Value) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = vec![];
    for value in record["values"].as_object().into_iter().flatten().flat_map(|(_, list)| array(list)) {
        let link = (text(value, "target_object").to_owned(), text(value, "target_record_id").to_owned());
        if value["attribute_type"] == "record-reference" && !link.1.is_empty() && !found.contains(&link) {
            found.push(link);
        }
    }
    found
}

/// A time for a form, in the time zone of this computer.
pub fn minutes(raw: &str) -> String {
    kit::moment(raw).map(|at| at.format(MINUTES).to_string()).unwrap_or_default()
}

/// A typed date, with or without a time, as Attio takes times.
pub fn instant(typed: &str) -> Option<String> {
    let typed = typed.trim().replace('T', " ");
    let at = NaiveDateTime::parse_from_str(&typed, MINUTES).ok().or_else(|| NaiveDate::parse_from_str(&typed, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))?;
    // An hour that the clocks skip is moved to the one after it.
    let local = Local.from_local_datetime(&at).earliest().or_else(|| Local.from_local_datetime(&at.checked_add_signed(chrono::Duration::hours(1))?).earliest())?;
    Some(local.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// `sub.example.com`, without anything before or after it.
fn is_domain(raw: &str) -> bool {
    let labels: Vec<&str> = raw.split('.').collect();
    let label = |label: &&str| (1..=63).contains(&label.len()) && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !label.starts_with('-') && !label.ends_with('-');
    let last = labels.last().is_some_and(|last| last.to_lowercase().starts_with("xn--") || (last.len() > 1 && last.bytes().all(|b| b.is_ascii_alphabetic())));
    labels.len() > 1 && labels.iter().all(label) && last
}

/// What a form shows for the values that a record has now.
pub fn typed(attribute: &Value, values: &Value) -> Value {
    let first = &values[0];
    match text(attribute, "type") {
        "checkbox" => json!(first["value"] == true),
        "date" => json!(text(first, "value").get(..10).unwrap_or_default()),
        "timestamp" => json!(minutes(text(first, "value"))),
        "number" | "rating" => json!(first["value"].as_f64().map(|n| n.to_string()).unwrap_or_default()),
        "currency" => json!(first["currency_value"].as_f64().map(|n| n.to_string()).unwrap_or_default()),
        "select" | "status" if attribute["many"] == true => array(values).iter().map(|value| text(&value["option"], "title").to_owned()).filter(|title| !title.is_empty()).collect(),
        "select" => json!(text(&first["option"], "title")),
        "status" => json!(text(&first["status"], "title")),
        "actor-reference" => json!(text(first, "referenced_actor_id")),
        kind => {
            let name = match kind {
                "domain" => "domain",
                "email-address" => "email_address",
                "phone-number" => "phone_number",
                _ => "value",
            };
            let shown: Vec<&str> = array(values).iter().map(|value| text(value, name)).filter(|one| !one.is_empty()).collect();
            json!(shown.join(", "))
        }
    }
}

/// The content of a form field as the list of values that Attio takes, empty for no value.
pub fn wire(attribute: &Value, typed: &Value) -> Result<Vec<Value>, String> {
    if let Some(chosen) = typed.as_array() {
        return Ok(chosen.iter().filter(|one| one.as_str().is_some_and(|one| !one.is_empty())).cloned().collect());
    }
    let kind = text(attribute, "type");
    if kind == "checkbox" {
        return Ok(vec![json!(*typed == true || *typed == "true")]);
    }
    let raw = typed.as_str().unwrap_or_default().trim();
    if raw.is_empty() {
        return Ok(vec![]);
    }
    match kind {
        "number" | "rating" | "currency" => kit::number(raw).map(|n| vec![json!(n)]).ok_or_else(|| "Enter a number, for example 1500 or 1,500.50".into()),
        "date" => NaiveDate::parse_from_str(raw, "%Y-%m-%d").map(|day| vec![json!(day.to_string())]).map_err(|_| "Enter a date like 2026-03-05".into()),
        "timestamp" => instant(raw).map(|at| vec![json!(at)]).ok_or_else(|| "Enter a date and time like 2026-03-05 14:30".into()),
        "actor-reference" => Ok(vec![json!({"referenced_actor_type": "workspace-member", "referenced_actor_id": raw})]),
        _ => {
            let parts: Vec<&str> = if attribute["many"] == true { raw.split(',').map(str::trim).filter(|part| !part.is_empty()).collect() } else { vec![raw] };
            match parts.iter().find(|part| kind == "domain" && !is_domain(part)) {
                Some(bad) => Err(format!("“{bad}” is not a domain, such as example.com")),
                None => Ok(parts.into_iter().map(Value::from).collect()),
            }
        }
    }
}

/// First and last name in the form Attio takes; it wants the full name as well.
pub fn person(first: &str, last: &str) -> Vec<Value> {
    let (first, last) = (first.trim(), last.trim());
    let full = format!("{first} {last}").trim().to_owned();
    if full.is_empty() { vec![] } else { vec![json!({"first_name": first, "last_name": last, "full_name": full})] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(value: Value) -> String {
        show(&value, &Names { members: BTreeMap::from([("m1".into(), "Анна".into())]), records: BTreeMap::from([("r1".into(), "Acme".into())]) })
    }

    #[test]
    fn every_kind_of_value_has_a_text() {
        let cases = [
            (json!({"attribute_type": "text", "value": "a\nb"}), "a b"),
            (json!({"attribute_type": "number", "value": 5}), "5"),
            (json!({"attribute_type": "checkbox", "value": false}), "No"),
            (json!({"attribute_type": "currency", "currency_value": 1234567.5, "currency_code": "USD"}), "$1,234,567.50"),
            (json!({"attribute_type": "currency", "currency_value": -1200, "currency_code": "JPY"}), "-¥1,200"),
            (json!({"attribute_type": "currency", "currency_value": 12, "currency_code": "CHF"}), "CHF 12.00"),
            (json!({"attribute_type": "location", "locality": "Алматы", "country_code": "KZ"}), "Алматы, KZ"),
            (json!({"attribute_type": "actor-reference", "referenced_actor_id": "m1"}), "Анна"),
            (json!({"attribute_type": "record-reference", "target_object": "companies", "target_record_id": "r1"}), "Acme"),
            (json!({"attribute_type": "record-reference", "target_object": "companies", "target_record_id": "123456789"}), "companies · 12345678"),
            (json!({"attribute_type": "status", "status": {"title": "Won"}}), "Won"),
            (json!({"attribute_type": "select", "option": "123456789"}), "12345678"),
            (json!({"attribute_type": "date", "value": "2026-03-05"}), "5 Mar 2026"),
            (json!({"attribute_type": "something new"}), "—"),
        ];
        for (value, text) in cases {
            assert_eq!(shown(value), text);
        }
    }

    #[test]
    fn times_near_now_are_relative() {
        let now = kit::moment("2026-03-05T12:00:00Z").unwrap();
        assert_eq!(moment("2026-03-05T11:55:00Z", now), "5 minutes ago");
        assert_eq!(moment("2026-03-05T15:00:00Z", now), "in 3 hours");
        assert_eq!(moment("2024-01-15T12:00:00Z", now), "15 Jan 2024");
        assert_eq!(moment("later", now), "later");
    }

    #[test]
    fn typed_values_become_what_attio_takes() {
        let attribute = |kind: &str, many: bool| json!({"type": kind, "many": many});
        assert_eq!(wire(&attribute("currency", false), &json!("$1,500.50")), Ok(vec![json!(1500.5)]));
        assert_eq!(wire(&attribute("domain", true), &json!("a.com, b.co.uk,")), Ok(vec![json!("a.com"), json!("b.co.uk")]));
        assert_eq!(wire(&attribute("select", true), &json!(["A, B", "C"])), Ok(vec![json!("A, B"), json!("C")]));
        assert_eq!(wire(&attribute("text", false), &json!("a, b")), Ok(vec![json!("a, b")]));
        assert_eq!(wire(&attribute("checkbox", false), &json!(false)), Ok(vec![json!(false)]));
        assert_eq!(wire(&attribute("date", false), &json!("2026-02-28")), Ok(vec![json!("2026-02-28")]));
        assert_eq!(wire(&attribute("text", false), &json!(" ")), Ok(vec![]));
        for (kind, bad) in [("number", "12k"), ("domain", "https://a.com"), ("domain", "a"), ("domain", "-a.com"), ("date", "2026-02-30"), ("timestamp", "tomorrow")] {
            assert!(wire(&attribute(kind, false), &json!(bad)).is_err(), "{kind} {bad}");
        }
        let at = instant("2026-03-05 14:30").unwrap();
        assert_eq!(minutes(&at), "2026-03-05 14:30");
    }

    #[test]
    fn names_of_people_and_records() {
        assert_eq!(person(" Анна ", ""), [json!({"first_name": "Анна", "last_name": "", "full_name": "Анна"})]);
        assert!(person(" ", "").is_empty());
        let custom = json!({"id": "123456789", "values": {"a": [{"attribute_type": "text", "value": "Shop"}], "who": [{"attribute_type": "personal-name", "full_name": "Anna B"}]}});
        assert_eq!(title(&custom, "shops"), "Anna B");
        assert_eq!(title(&json!({"id": "123456789", "values": {}}), "people"), "12345678");
    }

    #[test]
    fn a_form_shows_values_it_can_read_back() {
        let price = json!({"type": "currency", "many": false});
        assert_eq!(typed(&price, &json!([{"currency_value": 1234567.0}])), json!("1234567"));
        let tags = json!({"type": "select", "many": true});
        assert_eq!(typed(&tags, &json!([{"option": {"title": "A, B"}}, {"option": {"title": "C"}}])), json!(["A, B", "C"]));
        assert_eq!(typed(&json!({"type": "domain", "many": true}), &json!([{"domain": "a.com"}, {"domain": "b.com"}])), json!("a.com, b.com"));
    }
}
