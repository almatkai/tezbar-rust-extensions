//! The inputs of a model: from its schema to form fields, and from the form to a request.
use crate::kit::{self, text};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use tezbar_port_kit::web;

/// A model with more inputs than this is not for a form.
const MOST_FIELDS: usize = 120;
const MOST_CHOICES: usize = 500;

/// The words of a name with capitals: "num_outputs" becomes "Num Outputs".
fn titled(name: &str) -> String {
    let words = name.split('_').filter(|word| !word.is_empty()).map(|word| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    });
    words.collect::<Vec<_>>().join(" ")
}

/// Names that usually hold more than one line.
fn long(name: &str) -> bool {
    let name = name.to_lowercase();
    ["prompt", "text", "description", "instruction", "caption"].iter().any(|part| name.contains(part))
}

fn kind(schema: &Value, name: &str, choices: &[Value]) -> &'static str {
    let is = text(schema, "type");
    if !choices.is_empty() {
        "choice"
    } else if text(schema, "format") == "password" || schema["writeOnly"] == true || schema["x-cog-secret"] == true {
        "secret"
    } else if is == "boolean" {
        "boolean"
    } else if matches!(is, "integer" | "number") {
        "number"
    } else if text(schema, "format") == "uri" || (is == "array" && text(&schema["items"], "format") == "uri") {
        "file"
    } else if long(name) {
        "long"
    } else {
        "text"
    }
}

/// The form fields of a model, in the order its author chose.
pub fn fields(model: &Value) -> Vec<Value> {
    let schemas = &model["latest_version"]["openapi_schema"]["components"]["schemas"];
    let input = &schemas["Input"];
    let mut all: Vec<(&String, &Value)> = input["properties"].as_object().into_iter().flatten().take(MOST_FIELDS).collect();
    all.sort_by_key(|(_, schema)| kit::int(&schema["x-order"]).unwrap_or(0));
    let field = |(name, schema): (&String, &Value)| {
        // An input that refers to another schema has its choices there, under the same name.
        let choices = if schema["enum"].is_array() { &schema["enum"] } else if schema["allOf"].is_array() { &schemas[name]["enum"] } else { &Value::Null };
        let choices: Vec<Value> = kit::array(choices).iter().filter(|choice| !kit::show(choice).is_empty()).take(MOST_CHOICES).cloned().collect();
        let bound = |word: &str, key: &str| kit::number(&schema[key]).map(|limit| format!("{word} {limit}"));
        let bounds: Vec<String> = [bound("min", "minimum"), bound("max", "maximum")].into_iter().flatten().collect();
        let about = [kit::line(text(schema, "description")), bounds.join(", ")].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        let title = Some(kit::line(text(schema, "title"))).filter(|title| !title.is_empty()).unwrap_or_else(|| kit::line(&titled(name)));
        json!({
            "name": name, "title": title, "kind": kind(schema, name, &choices), "choices": choices, "about": about,
            "list": schema["type"] == "array", "type": if schema["type"] == "array" { &schema["items"]["type"] } else { &schema["type"] },
            "required": kit::array(&input["required"]).iter().any(|one| one == name.as_str()),
            "min": schema["minimum"], "max": schema["maximum"], "default": written(&schema["default"]),
        })
    };
    all.into_iter().map(field).collect()
}

/// A value as it is written into a field.
pub fn written(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => kit::plain(text, 100_000),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(written).collect();
            let simple = items.iter().all(|item| !item.is_array() && !item.is_object()) && !parts.iter().any(|part| part.contains([',', '\n']) || part.is_empty());
            if simple { parts.join(", ") } else { value.to_string() }
        }
        other => other.to_string(),
    }
}

fn split(raw: &str) -> Vec<String> {
    raw.split([',', '\n']).map(str::trim).filter(|part| !part.is_empty()).map(str::to_owned).collect()
}

fn numeral(raw: &str, field: &Value) -> Result<Value, String> {
    let title = text(field, "title");
    let value = if field["type"] == "integer" {
        raw.parse::<i64>().map(|n| json!(n)).map_err(|_| format!("{title} must be a whole number"))?
    } else {
        raw.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| json!(n)).ok_or_else(|| format!("{title} must be a number"))?
    };
    let size = kit::number(&value).unwrap_or(0.0);
    if let Some(least) = kit::number(&field["min"]).filter(|least| size < *least) {
        return Err(format!("{title} must be at least {least}"));
    }
    if let Some(most) = kit::number(&field["max"]).filter(|most| size > *most) {
        return Err(format!("{title} must be at most {most}"));
    }
    Ok(value)
}

fn numeric(field: &Value) -> bool {
    matches!(text(field, "type"), "integer" | "number")
}

fn list(raw: &str, field: &Value) -> Result<Value, String> {
    if let Ok(Value::Array(items)) = serde_json::from_str(raw) {
        return Ok(Value::Array(items));
    }
    let items = split(raw).into_iter().map(|item| if numeric(field) { numeral(&item, &json!({"title": field["title"], "type": field["type"]})) } else { Ok(json!(item)) });
    items.collect::<Result<Vec<_>, _>>().map(Value::Array)
}

/// The addresses typed for a file field.
fn links(raw: &str, field: &Value) -> Result<Vec<String>, String> {
    let typed = if field["list"] == true { split(raw) } else { vec![raw.trim().to_owned()].into_iter().filter(|link| !link.is_empty()).collect() };
    let checked = typed.iter().map(|link| web::safe_link(link).ok_or_else(|| format!("{} needs an address that starts with https:// or http://", text(field, "title"))));
    checked.collect()
}

/// What a filled form asks for.
#[derive(Default)]
pub struct Plan {
    pub input: Map<String, Value>,
    /// Files to upload: the input they belong to, whether it is a list, and their paths.
    pub files: Vec<(String, bool, Vec<PathBuf>)>,
    pub errors: Vec<(String, String)>,
    /// What the form starts with next time.
    pub last: Map<String, Value>,
}

fn chosen(value: &Value) -> Vec<PathBuf> {
    let paths = kit::array(value).iter().filter_map(Value::as_str).chain(value.as_str());
    paths.filter(|path| !path.is_empty()).map(PathBuf::from).collect()
}

pub fn plan(fields: &[Value], values: &Value) -> Plan {
    let mut plan = Plan::default();
    for field in fields {
        let (name, kind) = (text(field, "name").to_owned(), text(field, "kind"));
        if kind == "boolean" {
            let on = values[&name] == true;
            plan.last.insert(name.clone(), json!(on.to_string()));
            plan.input.insert(name, json!(on));
            continue;
        }
        let raw = text(values, if kind == "file" { format!("{name}__url") } else { name.clone() }.as_str()).trim().to_owned();
        let paths = if kind == "file" { chosen(&values[&name]) } else { vec![] };
        if raw.is_empty() && paths.is_empty() {
            if field["required"] == true {
                plan.errors.push((name, format!("{} is required", text(field, "title"))));
            }
            continue;
        }
        if kind != "secret" {
            plan.last.insert(name.clone(), json!(raw));
        }
        if !paths.is_empty() {
            let several = field["list"] == true;
            plan.files.push((name, several, if several { paths } else { paths.into_iter().take(1).collect() }));
            continue;
        }
        let value = match kind {
            "file" => links(&raw, field).map(|links| if field["list"] == true { json!(links) } else { json!(links.first()) }),
            "choice" => kit::array(&field["choices"]).iter().find(|choice| kit::show(choice) == raw).cloned().ok_or_else(|| format!("Choose one of the values for {}", text(field, "title"))),
            _ if field["list"] == true => list(&raw, field),
            "number" => numeral(&raw, field),
            _ if field["type"] == "object" => serde_json::from_str(&raw).ok().filter(Value::is_object).ok_or_else(|| format!("{} must be a JSON object", text(field, "title"))),
            _ => Ok(json!(raw)),
        };
        match value {
            Ok(value) => drop(plan.input.insert(name, value)),
            Err(error) => plan.errors.push((name, error)),
        }
    }
    plan
}

/// The nodes of one field. `last` holds what was entered the last time.
pub fn draw(field: &Value, screen: &Value) -> Vec<Value> {
    let (name, title, about) = (text(field, "name"), text(field, "title"), text(field, "about"));
    let marked = if field["required"] == true { format!("{title} *") } else { title.to_owned() };
    let start = screen["last"][name].as_str().unwrap_or_else(|| text(field, "default"));
    let node = |kind: &str, extra: Value| {
        let mut extra = extra;
        kit::set(&mut extra, "info", about);
        kit::field(kind, name, &marked, screen, json!(start), extra)
    };
    match text(field, "kind") {
        "choice" => {
            let options: Vec<Value> = kit::array(&field["choices"]).iter().map(|choice| json!([kit::show(choice), kit::show(choice)])).collect();
            let start = if start.is_empty() { options.first().map(|first| first[0].clone()).unwrap_or_default() } else { json!(start) };
            vec![kit::field("Dropdown", name, &marked, screen, start, json!({"options": options, "info": about}))]
        }
        "boolean" => vec![kit::field("Checkbox", name, &marked, screen, json!(start == "true"), json!({"label": title, "info": about}))],
        "file" => {
            let several = field["list"] == true;
            let (words, hint) = if several { ("URLs", "https://…, https://…") } else { ("URL", "https://…") };
            let picker = json!({"allowMultipleSelection": several, "canChooseDirectories": false, "info": about});
            vec![
                kit::field("FilePicker", name, &marked, screen, json!([]), picker),
                kit::field("TextField", &format!("{name}__url"), &format!("{title} {words}"), screen, json!(start), json!({"placeholder": hint})),
            ]
        }
        "secret" => vec![kit::field("PasswordField", name, &marked, screen, json!(""), json!({"info": about}))],
        "long" => vec![node("TextArea", json!({}))],
        _ => vec![node("TextField", json!({}))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Value {
        json!({"latest_version": {"openapi_schema": {"components": {"schemas": {
            "aspect_ratio": {"enum": ["1:1", "16:9"]},
            "Input": {"required": ["prompt", "image"], "properties": {
                "seed": {"type": "integer", "x-order": 5, "minimum": 0, "maximum": 100, "description": "Random seed"},
                "prompt": {"type": "string", "x-order": 0, "title": "Prompt"},
                "aspect_ratio": {"allOf": [{"$ref": "#/components/schemas/aspect_ratio"}], "x-order": 1, "default": "16:9"},
                "steps": {"enum": [1, 4], "type": "integer", "x-order": 2},
                "go_fast": {"type": "boolean", "default": true, "x-order": 3},
                "image": {"type": "string", "format": "uri", "x-order": 4},
                "images": {"type": "array", "items": {"type": "string", "format": "uri"}, "x-order": 6},
                "sizes": {"type": "array", "items": {"type": "integer"}, "x-order": 7, "default": [1, 2]},
                "hf_token": {"type": "string", "format": "password", "x-order": 8},
                "strength": {"type": "number", "x-order": 9, "maximum": 1},
            }},
        }}}}})
    }

    #[test]
    fn a_schema_becomes_fields_in_order() {
        let all = fields(&model());
        let shape: Vec<(&str, &str)> = all.iter().map(|f| (text(f, "name"), text(f, "kind"))).collect();
        assert_eq!(shape, [
            ("prompt", "long"), ("aspect_ratio", "choice"), ("steps", "choice"), ("go_fast", "boolean"), ("image", "file"), ("seed", "number"), ("images", "file"), ("sizes", "text"),
            ("hf_token", "secret"), ("strength", "number"),
        ]);
        assert_eq!((text(&all[1], "title"), text(&all[5], "about"), text(&all[7], "default")), ("Aspect Ratio", "Random seed · min 0, max 100", "1, 2"));
        for odd in [json!(null), json!({"latest_version": {"openapi_schema": []}}), json!({"latest_version": {"openapi_schema": {"components": {"schemas": {"Input": {"properties": {"a": 1, "b": null}}}}}}})] {
            for field in fields(&odd) {
                draw(&field, &json!({}));
            }
        }
    }

    #[test]
    fn a_form_becomes_an_input() {
        let all = fields(&model());
        let done = plan(&all, &json!({
            "prompt": " a cat ", "aspect_ratio": "1:1", "steps": "4", "go_fast": false, "image": ["/x/a.png", "/x/b.png"], "image__url": "", "seed": "7",
            "images": [], "images__url": "https://a.b/1.png, https://a.b/2.png", "sizes": "3, 4", "hf_token": "s3cret", "strength": "0,5",
        }));
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(Value::Object(done.input), json!({
            "prompt": "a cat", "aspect_ratio": "1:1", "steps": 4, "go_fast": false, "seed": 7, "images": ["https://a.b/1.png", "https://a.b/2.png"], "sizes": [3, 4],
            "hf_token": "s3cret", "strength": 0.5,
        }));
        assert_eq!(done.files, [("image".to_owned(), false, vec![PathBuf::from("/x/a.png")])]);
        assert!(!done.last.contains_key("hf_token") && done.last["prompt"] == "a cat" && done.last["go_fast"] == "false");
    }

    #[test]
    fn wrong_values_are_found_before_a_run() {
        let all = fields(&model());
        let done = plan(&all, &json!({"seed": "101", "steps": "9", "strength": "much", "sizes": "1, x", "images__url": "file:///etc/passwd"}));
        let wrong: Vec<&str> = done.errors.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(wrong, ["prompt", "steps", "image", "seed", "images", "sizes", "strength"]);
        assert_eq!(done.errors[3].1, "Seed must be at most 100");
    }

    #[test]
    fn lists_may_be_written_as_json() {
        let field = json!({"title": "T", "list": true, "type": "string"});
        assert_eq!(list("[\"a, b\", \"c\"]", &field).unwrap(), json!(["a, b", "c"]));
        assert_eq!(written(&json!(["a, b", "c"])), "[\"a, b\",\"c\"]");
        assert_eq!((written(&json!(0.5)), written(&json!(null)), written(&json!([]))), ("0.5".into(), String::new(), String::new()));
    }
}
