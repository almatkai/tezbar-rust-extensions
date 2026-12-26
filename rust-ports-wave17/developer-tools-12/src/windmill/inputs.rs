//! The inputs of a script or flow: from its JSON schema to form fields, and from the filled form
//! to the values that are sent.
use crate::kit::{array, chosen, field, strings, text};
use serde_json::{json, Number, Value};
use tezbar_port_kit::ui;

const FIELDS: usize = 100;
const OPTIONS: usize = 500;

/// A value for the server, or what has to be fetched for it first.
#[derive(Debug, PartialEq)]
pub enum Input {
    Ready(Value),
    /// The value of the resource with this path.
    Resource(String),
    /// The content of this file as Base64.
    File(String),
}

/// What the form needs to know of each input.
pub fn fields(schema: &Value) -> Vec<Value> {
    let required = strings(&schema["required"]);
    let known = schema["properties"].as_object().into_iter().flatten().take(FIELDS).enumerate();
    known
        .map(|(index, (name, property))| {
            let (kind, format) = (text(property, "type"), text(property, "format"));
            let resource = format.strip_prefix("resource-").filter(|_| kind == "object").unwrap_or_default();
            let look = match kind {
                "string" if text(property, "contentEncoding") == "base64" => "file",
                "string" if property["enum"].is_array() => "choice",
                "string" if matches!(format, "yaml" | "sql") => "area",
                "string" => "text",
                "integer" | "number" | "boolean" => kind,
                "object" if !resource.is_empty() => "resource",
                "object" | "array" => "json",
                _ => "any",
            };
            json!({
                "id": format!("input-{index}"), "name": name, "look": look, "resource": resource, "required": required.contains(name),
                "about": ui::bounded(text(property, "description"), 1000), "default": property["default"],
                "options": array(&property["enum"]).iter().take(OPTIONS).map(plain).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// A value as it stands in a text field.
fn plain(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The types of resources that the form offers a choice of.
pub fn resource_types(fields: &[Value]) -> Vec<String> {
    let mut all: Vec<String> = fields.iter().map(|field| text(field, "resource").to_owned()).filter(|kind| !kind.is_empty()).collect();
    all.sort();
    all.dedup();
    all
}

/// Puts the paths of the known resources into the fields.
pub fn offer(fields: &mut [Value], resources: &[Value]) {
    for field in fields.iter_mut().filter(|field| field["look"] == "resource") {
        let same = resources.iter().filter(|resource| text(resource, "resource_type") == text(field, "resource"));
        field["options"] = same.map(|resource| text(resource, "path")).filter(|path| !path.is_empty()).take(OPTIONS).collect();
    }
}

pub fn draw(screen: &Value) -> Vec<Value> {
    let one = |input: &Value| {
        let (id, name, look, default) = (text(input, "id"), text(input, "name"), text(input, "look"), &input["default"]);
        let title = format!("{}{}", ui::clean_line(name, 200), if input["required"] == true { "*" } else { "" });
        let info = json!({"info": input["about"]});
        match look {
            "boolean" => field("Checkbox", id, &title, screen, json!(*default == true), json!({"label": input["about"]})),
            "file" => field("FilePicker", id, &title, screen, json!([]), json!({"allowMultipleSelection": false, "info": input["about"]})),
            "choice" | "resource" => {
                let blank = [json!(["", "Not set"])];
                let options: Vec<Value> = blank.into_iter().chain(strings(&input["options"]).iter().map(|value| json!([value, ui::clean_line(value, 200)]))).collect();
                field("Dropdown", id, &title, screen, json!(plain(default)), json!({"options": options, "info": input["about"]}))
            }
            "area" => field("TextArea", id, &title, screen, json!(plain(default)), info),
            "json" | "any" => {
                let text = if default.is_null() { String::new() } else { default.to_string() };
                field("TextArea", id, &title, screen, json!(text), json!({"info": input["about"], "placeholder": "JSON"}))
            }
            _ => field("TextField", id, &title, screen, json!(plain(default)), info),
        }
    };
    array(&screen["fields"]).iter().map(one).collect()
}

/// Reads one field of the filled form. `None` leaves the input out, so its own default applies.
fn read(input: &Value, payload: &Value) -> Result<Option<Input>, String> {
    let (id, look, required) = (text(input, "id"), text(input, "look"), input["required"] == true);
    let raw = &payload["formValues"][id];
    let typed = plain(raw);
    let blank = typed.trim().is_empty();
    let missing = || if required { Err("This input is required".to_owned()) } else { Ok(None) };
    let ready = |value: Value| Ok(Some(Input::Ready(value)));
    match look {
        "boolean" => ready(json!(*raw == true)),
        "file" => chosen(payload, id).into_iter().next().map_or_else(missing, |path| Ok(Some(Input::File(path)))),
        "text" | "area" if !blank || !required => ready(json!(typed)),
        _ if blank => missing(),
        "integer" => typed.trim().parse::<i64>().map_err(|_| "Enter a whole number".into()).and_then(|number| ready(json!(number))),
        "number" => serde_json::from_str::<Number>(typed.trim()).map_err(|_| "Enter a number, such as 1.5".into()).and_then(|number| ready(number.into())),
        "choice" | "resource" if !strings(&input["options"]).contains(&typed) => Err("Choose one of the values".into()),
        "choice" => ready(json!(typed)),
        "resource" => Ok(Some(Input::Resource(typed))),
        "json" => serde_json::from_str(&typed).map_err(|_| "This is not valid JSON".into()).and_then(ready),
        _ => ready(serde_json::from_str(&typed).unwrap_or(Value::String(typed))),
    }
}

/// Things under the name of an input or the id of its field.
type Named<T> = Vec<(String, T)>;

/// The values by name, or the fields that are wrong.
pub fn collect(fields: &[Value], payload: &Value) -> Result<Named<Input>, Named<String>> {
    let (mut values, mut errors) = (vec![], vec![]);
    for input in fields {
        match read(input, payload) {
            Ok(Some(value)) => values.push((text(input, "name").to_owned(), value)),
            Ok(None) => {}
            Err(error) => errors.push((text(input, "id").to_owned(), error)),
        }
    }
    if errors.is_empty() { Ok(values) } else { Err(errors) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({"required": ["city", "db"], "properties": {
            "city": {"type": "string", "default": "Алматы"},
            "days": {"type": "integer", "default": 3},
            "rate": {"type": "number"},
            "dry": {"type": "boolean", "description": "Only look", "default": true},
            "level": {"type": "string", "enum": ["low", "high"]},
            "db": {"type": "object", "format": "resource-postgresql"},
            "tags": {"type": "array", "default": ["a"]},
            "file": {"type": "string", "contentEncoding": "base64"},
            "query": {"type": "string", "format": "sql"},
            "odd": {},
        }})
    }

    #[test]
    fn a_schema_becomes_fields_and_values() {
        let mut all = fields(&schema());
        assert_eq!(all.iter().map(|field| text(field, "look")).collect::<Vec<_>>(), ["text", "integer", "number", "boolean", "choice", "resource", "json", "file", "area", "any"]);
        assert_eq!(resource_types(&all), ["postgresql"]);
        offer(&mut all, &[json!({"path": "u/me/db", "resource_type": "postgresql"}), json!({"path": "u/me/s3", "resource_type": "s3"}), json!(null)]);
        let drawn = draw(&json!({"fields": all}));
        assert_eq!((&drawn[0]["props"]["title"], &drawn[0]["props"]["defaultValue"], &drawn[6]["props"]["defaultValue"]), (&json!("city*"), &json!("Алматы"), &json!("[\"a\"]")));
        assert_eq!(drawn[5]["children"][1]["props"]["value"], "u/me/db");
        let payload = json!({"formValues": {"input-0": "Осло", "input-1": " 7 ", "input-2": "", "input-3": false, "input-4": "", "input-5": "u/me/db", "input-6": "[1, {\"b\": null}]", "input-7": ["/srv/a.bin"], "input-8": "", "input-9": "plain"}});
        let values = collect(&all, &payload).unwrap();
        let ready = |value: Value| Input::Ready(value);
        assert_eq!(values, [
            ("city".into(), ready(json!("Осло"))), ("days".into(), ready(json!(7))), ("dry".into(), ready(json!(false))), ("db".into(), Input::Resource("u/me/db".into())),
            ("tags".into(), ready(json!([1, {"b": null}]))), ("file".into(), Input::File("/srv/a.bin".into())), ("query".into(), ready(json!(""))), ("odd".into(), ready(json!("plain"))),
        ]);
    }

    #[test]
    fn wrong_input_is_named() {
        let all = fields(&schema());
        let payload = json!({"formValues": {"input-0": " ", "input-1": "1.5", "input-2": "NaN", "input-4": "middle", "input-5": "", "input-6": "[1"}});
        let errors = collect(&all, &payload).unwrap_err();
        assert_eq!(errors.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["input-0", "input-1", "input-2", "input-4", "input-5", "input-6"]);
        for odd in [json!(null), json!([]), json!({"properties": []}), json!({"properties": {"a": null, "b": 5}})] {
            let all = fields(&odd);
            assert!(draw(&json!({"fields": all})).len() <= 2 && collect(&all, &json!(null)).is_ok());
        }
    }
}
