//! What several extensions of this lane share: host calls, common screens and number formats.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A form field, or the choice of a dropdown under `value`.
pub fn field<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["formValues"], name)
}

pub fn preference<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["preferences"], name).trim()
}

pub fn argument<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["argumentValues"], name).trim()
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx
        .host("host.clipboard.read", json!({"format": "text"}))
        .await
        .map_err(|_| "Tezbar could not read the clipboard")?;
    let text = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    Ok(text.trim().to_owned())
}

/// Closing the launcher is a courtesy after the real work, so a refusal is not an error.
pub async fn hide(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
}

pub async fn confirm(ctx: &ExtensionContext, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": button,
        "message": message,
        "buttons": ["Cancel", button],
        "cancelId": 0,
        "defaultId": 0,
        "type": "warning",
        "primaryAction": {"title": button, "style": "destructive"},
    });
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// Adds a line that tells what just happened to a screen.
pub fn noticed(mut reply: Value, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(message, "", success)["effects"].take();
    reply
}

/// An action whose id never changes. Fields that answer to every key press need this: the next
/// key press can already be on its way with the id of the screen before.
pub fn fixed(view: &mut View, id: &str, verb: &str, data: impl Into<Value>) -> String {
    view.routes.insert(id.into(), json!({"verb": verb, "data": data.into()}));
    id.into()
}

/// What a screen about a problem offers besides trying again.
#[derive(Clone, Copy, PartialEq)]
pub enum Also {
    Nothing,
    Settings,
    Back,
}

/// A screen for something that did not load, with a way to try again.
pub fn trouble(state: &mut Value, title: &str, heading: &str, reason: &str, also: Also) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if also == Also::Settings {
        actions.push(view.action("Open Settings", "settings", Value::Null));
    }
    let mut props = json!({});
    if also == Also::Back {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", heading, reason, &actions)]);
    finish(view, state, title, root)
}

/// A screen that says which setting is missing.
pub fn setup(state: &mut Value, title: &str, heading: &str, how: &str) -> Value {
    let mut view = View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("Try Again", "refresh", Value::Null),
    ];
    let root = ui::node("List", json!({}), vec![ui::empty("List.EmptyView", heading, how, &actions)]);
    finish(view, state, title, root)
}

pub fn option(value: &str, title: &str) -> Value {
    ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])
}

/// Adds the message under a field when there is one.
pub fn with_error(mut props: Value, error: Option<&str>) -> Value {
    if let Some(error) = error {
        props["error"] = json!(error);
    }
    props
}

pub fn label(family: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{family}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

/// Puts a mark between every three digits: `1234567` becomes `1,234,567`.
pub fn group(digits: &str, mark: char) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let count = digits.chars().count();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (count - index).is_multiple_of(3) {
            out.push(mark);
        }
        out.push(digit);
    }
    out
}

/// `real_estate` becomes `Real estate`.
pub fn readable(raw: &str) -> String {
    let text = ui::clean_line(&raw.replace('_', " "), 120);
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A number that arrives as JSON number or text.
pub fn number(value: &Value) -> Option<f64> {
    let parsed = value.as_f64().or_else(|| value.as_str()?.trim().parse().ok());
    parsed.filter(|n: &f64| n.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_are_grouped() {
        for (raw, expected) in [("", ""), ("1", "1"), ("123", "123"), ("1234", "1,234"), ("1234567", "1,234,567")] {
            assert_eq!(group(raw, ','), expected);
        }
    }

    #[test]
    fn category_names_become_readable() {
        assert_eq!(readable("real_estate"), "Real estate");
        assert_eq!(readable("ценные_бумаги"), "Ценные бумаги");
        assert_eq!(readable(""), "");
    }

    #[test]
    fn numbers_come_as_text_or_number() {
        assert_eq!(number(&json!("2.5")), Some(2.5));
        assert_eq!(number(&json!(3)), Some(3.0));
        for bad in [json!("NaN"), json!("inf"), json!(null), json!("x")] {
            assert_eq!(number(&bad), None);
        }
    }
}
