//! Anytype's records in the short form the screens use, and the values of their properties.
use super::api::{ids, Api};
use crate::kit::{self, array, icon, text};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::{json, Value};
use tezbar_port_kit::ui;
use unicode_segmentation::UnicodeSegmentation;

pub const COLORS: [&str; 10] = ["grey", "yellow", "orange", "red", "pink", "purple", "blue", "ice", "teal", "lime"];
pub const FORMATS: [&str; 11] = ["text", "number", "select", "multi_select", "date", "files", "checkbox", "url", "email", "phone", "objects"];
/// Properties that Anytype keeps itself, or that forms show in a place of their own.
const OWN: [&str; 11] =
    ["description", "type", "added_date", "created_date", "creator", "last_modified_date", "last_modified_by", "last_opened_date", "links", "backlinks", "source"];
/// Types whose objects are made in other ways.
const NOT_CREATED: [&str; 9] = ["audio", "chat", "file", "image", "object_type", "tag", "template", "video", "participant"];

pub fn icon_names() -> impl Iterator<Item = &'static str> {
    include_str!("icons.txt").lines().filter(|name| !name.is_empty())
}

pub fn format_name(format: &str) -> &'static str {
    match format {
        "text" => "Text",
        "number" => "Number",
        "select" => "Select",
        "multi_select" => "Multi-Select",
        "date" => "Date",
        "files" => "Files",
        "checkbox" => "Checkbox",
        "url" => "URL",
        "email" => "Email",
        "phone" => "Phone",
        "objects" => "Objects",
        _ => "Other",
    }
}

fn property_of<'a>(raw: &'a Value, key: &str) -> &'a Value {
    array(&raw["properties"]).iter().find(|p| p["key"] == key).unwrap_or(&Value::Null)
}

fn tags(raw: &Value) -> Vec<Value> {
    let one = |tag: &Value| json!({"id": tag["id"], "name": ui::clean_line(text(tag, "name"), 200), "color": tag["color"]});
    array(raw).iter().filter(|t| t["id"].is_string()).map(one).collect()
}

/// A record of `kind`, which is the last part of its API path.
pub fn entry(kind: &str, space: &str, raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str().filter(|id| !id.is_empty())?;
    let own_space = raw["space_id"].as_str().filter(|s| !s.is_empty()).unwrap_or(space);
    let line = |key: &str, limit| ui::clean_line(text(raw, key), limit);
    let mut name = line("name", 300);
    let snippet = line("snippet", 300);
    if name.is_empty() {
        // Notes have no name, only text.
        name = [snippet.as_str(), text(raw, "global_name"), "Untitled"].into_iter().find(|s| !s.is_empty()).unwrap_or_default().to_owned();
    }
    let mut out = json!({
        "kind": kind, "id": id, "space": own_space, "name": name, "icon": raw["icon"], "layout": raw["layout"], "key": raw["key"],
    });
    let extra = match kind {
        "spaces" => {
            let chat = matches!(text(raw, "object"), "anytype.chatspace" | "anytype.onetoone" | "chat");
            json!({"space": id, "chat": chat, "description": line("description", 500)})
        }
        "types" => json!({"plural": line("plural_name", 300), "properties": links(&raw["properties"])}),
        "properties" => json!({"format": raw["format"]}),
        "members" => json!({"role": raw["role"], "status": raw["status"], "global": line("global_name", 300), "layout": "participant"}),
        "tags" => json!({"color": raw["color"]}),
        _ => {
            let kind = &raw["type"];
            let source = property_of(raw, "source")["url"].as_str().and_then(tezbar_port_kit::web::safe_link);
            let dates: Vec<&str> = ["last_modified_date", "created_date", "last_opened_date"].iter().map(|key| text(property_of(raw, key), "date")).collect();
            json!({
                "snippet": snippet, "type": {"id": kind["id"], "key": kind["key"], "name": ui::clean_line(text(kind, "name"), 200), "icon": kind["icon"]},
                "source": source, "dates": dates, "tags": tags(&property_of(raw, "tag")["multi_select"]),
            })
        }
    };
    if let (Some(out), Value::Object(extra)) = (out.as_object_mut(), extra) {
        out.extend(extra);
    }
    Some(out)
}

pub fn entries(kind: &str, space: &str, rows: &[Value]) -> Vec<Value> {
    rows.iter().filter_map(|raw| entry(kind, space, raw)).collect()
}

/// The part of a record that other screens need.
pub fn brief(entry: &Value) -> Value {
    let mut out = json!({});
    for key in ["kind", "id", "space", "name", "layout", "key", "format", "color", "description", "chat"] {
        if !entry[key].is_null() {
            out[key] = entry[key].clone();
        }
    }
    out["type"] = json!({"id": entry["type"]["id"], "key": entry["type"]["key"], "name": entry["type"]["name"]});
    out
}

/// How a type or an API request refers to a property.
pub fn links(raw: &Value) -> Vec<Value> {
    let one = |p: &Value| json!({"id": p["id"], "key": p["key"], "name": ui::clean_line(text(p, "name"), 200), "format": p["format"]});
    array(raw).iter().filter(|p| p["key"].is_string()).map(one).collect()
}

pub fn is_list(entry: &Value) -> bool {
    matches!(text(entry, "layout"), "set" | "collection")
}

/// Whether the user can make objects of this type here.
pub fn creatable(kind: &Value) -> bool {
    !NOT_CREATED.contains(&text(kind, "key"))
}

/// The properties a form asks for. Files cannot be sent through the API.
pub fn editable(properties: &Value) -> Vec<Value> {
    array(properties).iter().filter(|p| !OWN.contains(&text(p, "key")) && p["format"] != "files" && FORMATS.contains(&text(p, "format"))).cloned().collect()
}

// ---- Pictures ----------------------------------------------------------------------------------

/// Loads the pictures that Anytype serves itself. A missing one only means a plain icon.
pub async fn pictures(api: &Api, rows: &mut [Value]) {
    let wanted: Vec<(usize, String)> =
        rows.iter().enumerate().filter_map(|(index, row)| Some((index, row["icon"]["file"].as_str()?.to_owned()))).take(40).collect();
    let api = api.clone();
    let found = kit::fan_out(wanted, 8, move |(index, address)| {
        let api = api.clone();
        async move { (index, api.picture(address).await) }
    })
    .await;
    for (index, picture) in found {
        if let Some(row) = rows.get_mut(index) {
            row["image"] = json!(picture);
        }
    }
}

pub fn tint(color: &str) -> &'static str {
    match color {
        "yellow" => "yellow",
        "orange" => "orange",
        "red" => "red",
        "pink" => "magenta",
        "purple" => "purple",
        "blue" | "ice" => "blue",
        "teal" | "lime" => "green",
        _ => "secondary",
    }
}

/// The nearest icon the app can draw for one of Anytype's names.
fn nearest(name: &str) -> &'static str {
    const KNOWN: [(&str, &str); 28] = [
        ("checkbox", "checkmark"), ("checkmark", "checkmark"), ("person", "person"), ("people", "person"), ("man", "person"), ("woman", "person"), ("body", "person"),
        ("folder", "folder"), ("layers", "folder"), ("albums", "folder"), ("library", "folder"), ("bookmark", "star"), ("star", "star"), ("heart", "heart"),
        ("link", "link"), ("globe", "globe"), ("earth", "globe"), ("calendar", "calendar"), ("time", "clock"), ("alarm", "clock"), ("warning", "warning"),
        ("alert", "warning"), ("code", "code"), ("terminal", "terminal"), ("trash", "trash"), ("settings", "gear"), ("search", "magnifyingglass"), ("document", "document"),
    ];
    KNOWN.iter().find(|(start, _)| name.starts_with(start)).map_or("circle", |(_, icon)| icon)
}

pub fn mark(entry: &Value) -> Value {
    let (layout, raw) = (text(entry, "layout"), &entry["icon"]);
    if let Some(picture) = entry["image"].as_str() {
        let round = matches!(layout, "participant" | "profile") || entry["chat"] == true;
        return json!({"source": picture, "mask": if round { "circle" } else { "roundedRectangle" }});
    }
    if let Some(emoji) = raw["emoji"].as_str().filter(|e| !e.is_empty() && e.len() <= 40) {
        return json!({"source": emoji});
    }
    if let Some(name) = raw["name"].as_str() {
        return icon(nearest(name), tint(text(raw, "color")));
    }
    if let Some(name) = entry["type"]["icon"]["name"].as_str() {
        return icon(nearest(name), "secondary");
    }
    let plain = match (text(entry, "kind"), layout) {
        ("spaces", _) => if entry["chat"] == true { "message" } else { "globe" },
        ("members", _) | (_, "participant" | "profile") => "person",
        ("properties", _) => "gear",
        ("tags", _) => return icon("circle", tint(text(entry, "color"))),
        (_, "action") => "checkmark",
        (_, "set" | "collection") => "folder",
        (_, "bookmark") => "star",
        _ => "document",
    };
    icon(plain, "secondary")
}

/// Whether the text is exactly one emoji.
pub fn is_emoji(raw: &str) -> bool {
    let pictured = |c: char| matches!(u32::from(c), 0xa9 | 0xae | 0x203c..=0x3299 | 0x1f000..=0x1faff);
    raw.graphemes(true).count() == 1 && raw.chars().any(pictured) && !raw.chars().any(char::is_alphabetic)
}

// ---- Property values ---------------------------------------------------------------------------

fn local(raw: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(raw.trim()).ok().map(|at| at.with_timezone(&Local))
}

/// A date as it can be typed: with the time only when there is one.
pub fn date_text(raw: &str) -> String {
    local(raw).map(|at| at.format(if at.format("%H:%M").to_string() == "00:00" { "%Y-%m-%d" } else { "%Y-%m-%d %H:%M" }).to_string()).unwrap_or_default()
}

fn typed_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.to_rfc3339());
    }
    let day = |format| NaiveDate::parse_from_str(raw, format).ok()?.and_hms_opt(0, 0, 0);
    let moment = |format| NaiveDateTime::parse_from_str(raw, format).ok();
    let at = day("%Y-%m-%d").or_else(|| day("%d.%m.%Y")).or_else(|| moment("%Y-%m-%d %H:%M")).or_else(|| moment("%Y-%m-%dT%H:%M")).or_else(|| moment("%Y-%m-%dT%H:%M:%S"))?;
    Local.from_local_datetime(&at).earliest().map(|at| at.to_rfc3339())
}

/// The value of a property as its form field holds it.
pub fn form_value(property: &Value) -> Value {
    let format = text(property, "format");
    let value = &property[format];
    match format {
        "number" => json!(if value.is_number() { value.to_string() } else { String::new() }),
        "select" => json!(text(value, "id")),
        "multi_select" | "objects" => json!(ids(value)),
        "date" => json!(date_text(value.as_str().unwrap_or_default())),
        "checkbox" => json!(value == true),
        _ => json!(value.as_str().unwrap_or_default()),
    }
}

/// What the API gets for a value from a form. `options` are the ids that may be chosen.
pub fn request_value(property: &Value, typed: &Value, options: &[String]) -> Result<Value, String> {
    let (format, name) = (text(property, "format"), text(property, "name"));
    let written = typed.as_str().unwrap_or_default().trim();
    let known = |id: &String| options.contains(id);
    let value = match format {
        "number" if written.is_empty() => Value::Null,
        "number" => {
            let written = written.replace(',', ".");
            let whole = written.parse::<i64>().ok().map(|n| json!(n));
            whole.or_else(|| written.parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| json!(n))).ok_or_else(|| format!("{name} must be a number"))?
        }
        "date" if written.is_empty() => Value::Null,
        "date" => json!(typed_date(written).ok_or_else(|| format!("{name} must look like 2026-12-31 or 2026-12-31 18:30"))?),
        "select" if written.is_empty() => Value::Null,
        "select" if known(&written.to_owned()) => json!(written),
        "multi_select" | "objects" if ids(typed).iter().all(known) => json!(ids(typed)),
        "select" | "multi_select" | "objects" => return Err(format!("Choose {name} again")),
        "checkbox" => json!(typed == true),
        _ => json!(written),
    };
    let mut out = json!({"key": property["key"]});
    out[format] = value;
    Ok(out)
}

pub fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(list) => list.is_empty(),
        _ => false,
    }
}

/// The text of a property in the detail view. `names` holds the names of linked objects by id.
pub fn shown(property: &Value, names: &Value) -> String {
    let format = text(property, "format");
    let value = &property[format];
    match format {
        "select" => text(value, "name").to_owned(),
        "multi_select" => array(value).iter().map(|tag| text(tag, "name")).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", "),
        "date" => date_text(value.as_str().unwrap_or_default()),
        "objects" | "files" => {
            let all = ids(value);
            let named: Vec<&str> = all.iter().filter_map(|id| names[id.as_str()].as_str()).collect();
            let rest = all.len() - named.len();
            match (named.is_empty(), rest) {
                (_, 0) => named.join(", "),
                (true, many) => format!("{many} linked"),
                (false, many) => format!("{} and {many} more", named.join(", ")),
            }
        }
        _ => kit::show(value),
    }
}

/// The properties worth showing, in a fixed order.
pub fn listed(raw: &Value) -> Vec<Value> {
    const HIDDEN: [&str; 6] = ["added_date", "last_modified_date", "last_opened_date", "creator", "links", "type"];
    const ORDER: [&str; 11] = ["text", "number", "select", "multi_select", "checkbox", "phone", "date", "objects", "files", "email", "url"];
    let mut found: Vec<Value> = array(&raw["properties"]).iter().filter(|p| !HIDDEN.contains(&text(p, "key"))).cloned().collect();
    found.sort_by_key(|p| (p["key"] != "description", ORDER.iter().position(|f| p["format"] == *f)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_become_short() {
        let raw = json!({
            "id": "o1", "name": "", "snippet": "Текст\nзаметки", "layout": "note", "space_id": "s1", "type": {"id": "t", "key": "note", "name": "Note"},
            "properties": [{"key": "source", "format": "url", "url": "javascript:x"}, {"key": "tag", "format": "multi_select", "multi_select": [{"id": "a", "name": "A", "color": "red"}]}],
        });
        let short = entry("objects", "", &raw).unwrap();
        assert_eq!((text(&short, "name"), text(&short, "space"), &short["source"]), ("Текст заметки", "s1", &Value::Null));
        assert_eq!(short["tags"][0]["name"], "A");
        assert!(entry("objects", "", &json!({"name": "x"})).is_none() && entry("spaces", "", &json!(5)).is_none());
        assert_eq!(entry("spaces", "", &json!({"id": "s", "object": "anytype.chatspace"})).unwrap()["chat"], true);
        assert!(brief(&short)["snippet"].is_null());
    }

    #[test]
    fn emoji_are_recognised() {
        for good in ["🎉", "👩‍💻", "❤️", "🇰🇿", "1️⃣"] {
            assert!(is_emoji(good), "{good}");
        }
        for bad in ["", "a", "я", "1", "🎉🎉", "漢", "#"] {
            assert!(!is_emoji(bad), "{bad}");
        }
    }

    #[test]
    fn typed_values_become_requests() {
        let value = |format: &str, typed: Value| request_value(&json!({"key": "k", "name": "N", "format": format}), &typed, &["a".into(), "b".into()]).map(|v| v[format].clone());
        assert_eq!(value("number", json!(" 5 ")).unwrap(), json!(5));
        assert_eq!(value("number", json!("1,5")).unwrap(), json!(1.5));
        assert_eq!(value("number", json!("")).unwrap(), Value::Null);
        assert!(value("number", json!("пять")).is_err() && value("number", json!("inf")).is_err());
        assert_eq!(value("select", json!("a")).unwrap(), json!("a"));
        assert!(value("select", json!("z")).is_err() && value("multi_select", json!(["a", "z"])).is_err());
        assert_eq!(value("objects", json!(["b"])).unwrap(), json!(["b"]));
        assert_eq!((value("checkbox", json!(true)).unwrap(), value("checkbox", Value::Null).unwrap()), (json!(true), json!(false)));
        assert_eq!(value("text", json!("Привет 🎉")).unwrap(), json!("Привет 🎉"));
        for good in ["2026-12-31", "31.12.2026", "2026-12-31 18:30", "2026-12-31T18:30:00Z"] {
            assert!(value("date", json!(good)).unwrap().as_str().unwrap().starts_with("202"), "{good}");
        }
        assert!(value("date", json!("tomorrow")).is_err() && value("date", json!("2026-02-30")).is_err());
    }

    #[test]
    fn a_date_survives_the_form() {
        let sent = typed_date("2026-05-06 07:08").unwrap();
        assert_eq!((date_text(&sent), date_text(&typed_date("2026-05-06").unwrap()), date_text("x")), ("2026-05-06 07:08".into(), "2026-05-06".into(), String::new()));
        assert_eq!(form_value(&json!({"format": "number", "number": 1.5})), json!("1.5"));
        assert_eq!(form_value(&json!({"format": "select", "select": null})), json!(""));
    }

    #[test]
    fn properties_are_shown_in_order() {
        let raw = json!({"properties": [
            {"key": "u", "format": "url", "url": "https://a.example"}, {"key": "creator", "format": "text", "text": "x"},
            {"key": "n", "format": "number", "number": 3}, {"key": "description", "format": "text", "text": "d"},
        ]});
        let keys: Vec<Value> = listed(&raw).iter().map(|p| p["key"].clone()).collect();
        assert_eq!(keys, ["description", "n", "u"]);
        let linked = json!({"format": "objects", "objects": ["a", "b"]});
        assert_eq!((shown(&linked, &json!({"a": "Мост"})), shown(&linked, &json!({}))), ("Мост and 1 more".into(), "2 linked".into()));
    }

    #[test]
    fn every_icon_name_has_a_drawing() {
        assert!(icon_names().count() > 300 && icon_names().all(|name| !nearest(name).is_empty()));
        assert_eq!((nearest("person-add"), nearest("rocket")), ("person", "circle"));
    }
}
