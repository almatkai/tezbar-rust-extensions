//! The cookies in a header such as `a=1; b=2`, to look at, change and copy in another form.
use crate::kit::{self, danger, given, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The number a key stands for, when a JavaScript object would sort it among its numbers.
fn index(key: &str) -> Option<u32> {
    key.parse::<u32>().ok().filter(|n| *n != u32::MAX && n.to_string() == key)
}

/// Pairs in the order of a JavaScript object: whole numbers first, then the others as they came.
/// A name that comes again replaces the value and keeps its place.
fn object(pairs: impl Iterator<Item = (String, String)>) -> Map<String, Value> {
    let mut all = Map::new();
    for (key, value) in pairs {
        all.insert(key, json!(value));
    }
    let mut pairs: Vec<(String, Value)> = all.into_iter().collect();
    pairs.sort_by_key(|(key, _)| index(key).map_or((1, 0), |n| (0, n)));
    pairs.into_iter().collect()
}

/// Of `a=b=c` only `b` counts as the value. Parts without a name or a value are left out.
fn parse(raw: &str) -> Map<String, Value> {
    let pair = |part: &str| {
        let mut pieces = part.split('=');
        let (key, value) = (pieces.next()?, pieces.next()?);
        (!key.trim().is_empty() && !value.is_empty()).then(|| (key.trim().to_owned(), value.to_owned()))
    };
    object(raw.trim().split(';').filter_map(pair))
}

fn pairs(cookies: &Value) -> impl Iterator<Item = (&str, &str)> {
    cookies.as_object().into_iter().flatten().map(|(key, value)| (key.as_str(), value.as_str().unwrap_or_default()))
}

fn edited(cookies: &Value, old: &str, key: &str, value: &str) -> Value {
    Value::Object(object(pairs(cookies).map(|(k, v)| if k == old { (key.to_owned(), value.to_owned()) } else { (k.to_owned(), v.to_owned()) })))
}

fn header(cookies: &Value) -> String {
    pairs(cookies).map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>().join("; ")
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

struct Cookies;

impl App for Cookies {
    fn home(&self, payload: &Value) -> Value {
        kit::listing("cookies", json!({"cookies": parse(text(&payload["argumentValues"], "cookies"))}))
    }

    async fn load(&self, _: &ExtensionContext, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let cookies = &screen["cookies"];
        if screen["editing"].is_string() {
            let old = text(screen, "editing");
            let fields = vec![
                kit::field("TextField", "key", "Key", screen, json!(old), json!({})),
                kit::field("TextArea", "value", "Value", screen, cookies[old].clone(), json!({})),
            ];
            let ids = vec![view.submit("Save", "save", old), view.action("Discard Changes", "discard", Value::Null)];
            return Page::new("Edit Cookie", kit::form(fields, ids));
        }
        let (found, hidden) = kit::window(screen, pairs(cookies), |(key, value)| format!("{key} {value}"));
        let mut rows = vec![];
        let (all, everything) = (header(cookies), pretty(cookies));
        for (key, value) in found {
            let actions = vec![
                view.action("Edit Item", "edit", key),
                kit::copy(view, "Copy All As Text", &all, "Copied"),
                kit::copy(view, "Copy All As Object", &everything, "Copied"),
                kit::copy(view, "Copy Item As Text", &format!("{key}={value}"), "Copied"),
                kit::copy(view, "Copy Item As Object", &pretty(&json!({key: value})), "Copied"),
                danger(view, "Delete Item", "delete", key),
            ];
            rows.push(Row { id: key, title: key, subtitle: value, icon: kit::icon("raycast-text", "secondary-text"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            rows.push(kit::nothing(screen, "No cookies found", "Please provide a valid cookie string, such as name=value; other=value.", &[]));
        }
        Page::new("Cookies", kit::searchable(screen, "Search cookies", hidden, rows))
    }

    async fn act(&self, _: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let name = data.as_str().unwrap_or_default();
        match verb {
            "edit" if screen["cookies"][name].is_string() => {
                (screen["editing"], screen["values"], screen["errors"]) = (json!(name), Value::Null, Value::Null);
                screen["server"] = json!(false);
            }
            "delete" => {
                if let Some(cookies) = screen["cookies"].as_object_mut() {
                    // The others keep their places.
                    cookies.shift_remove(name);
                }
            }
            "save" => {
                let value = ui::text(&payload["formValues"], "value");
                let empty = [("key", "Key is required", given(payload, "key").is_empty()), ("value", "Value is required", value.trim().is_empty())];
                let errors: Vec<(&str, String)> = empty.iter().filter(|(.., empty)| *empty).map(|(field, error, _)| (*field, (*error).to_owned())).collect();
                if !errors.is_empty() {
                    return Err(kit::invalid(screen, payload, &errors));
                }
                screen["cookies"] = edited(&screen["cookies"], name, given(payload, "key"), value);
                (screen["editing"], screen["server"]) = (Value::Null, json!(true));
            }
            "discard" => (screen["editing"], screen["server"]) = (Value::Null, json!(true)),
            _ => {}
        }
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Cookies, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_read_as_the_original_reads_them() {
        for (raw, expected) in [
            ("Foo=test;Bar=hello;", r#"{"Foo":"test","Bar":"hello"}"#),
            (" a = 1 ; b=x y ;c=;=d;e;; ", r#"{"a":" 1 ","b":"x y "}"#),
            ("t=ab==;u=1=2", r#"{"t":"ab","u":"1"}"#),
            ("b=1;a=2;b=3", r#"{"b":"3","a":"2"}"#),
            ("z=1;10=a;2=b;02=c;4294967295=d", r#"{"2":"b","10":"a","z":"1","02":"c","4294967295":"d"}"#),
            ("имя=Ёж 🦔", r#"{"имя":"Ёж 🦔"}"#),
            ("", "{}"),
            ("no cookies", "{}"),
        ] {
            assert_eq!(Value::Object(parse(raw)).to_string(), expected, "{raw}");
        }
    }

    #[test]
    fn an_edit_keeps_the_place() {
        let cookies = Value::Object(parse("a=1;b=2;c=3"));
        assert_eq!(header(&edited(&cookies, "b", "x", "9")), "a=1; x=9; c=3");
        assert_eq!(header(&edited(&cookies, "c", "a", "9")), "a=9; b=2");
        assert_eq!(header(&edited(&cookies, "none", "x", "9")), "a=1; b=2; c=3");
    }
}
