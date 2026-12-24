//! Small pieces all five extensions share: confirmation, settings, error screens, tables.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Only reachable when the manifest and the code disagree.
pub const UNKNOWN: &str = "Unknown command";

/// Asks before something that cannot be taken back. Anything but a clear yes is a no.
pub async fn confirm(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    button: &str,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"}),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1))
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"}))
        .await?;
    Ok(sdk::unchanged())
}

/// Adds a message to a view that is being returned.
pub fn notify(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

/// Finishes a view that does not poll.
pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A full-screen explanation: what is wrong or missing, and what to press.
pub fn message(view: View, state: &mut Value, title: &str, markdown: &str, back: Option<String>) -> Value {
    let ids: Vec<Value> = view.actions.iter().map(|a| a["id"].clone()).collect();
    let mut props = json!({"markdown": markdown, "actionIds": ids});
    if let Some(back) = back {
        props["backActionId"] = json!(back);
    }
    finish(view, state, title, ui::node("Detail", props, vec![]))
}

/// A failed search of a list that the service answers. The field stays, so the text can be corrected.
pub fn search_failed(view: View, state: &mut Value, title: &str, reason: &str) -> Value {
    let ids: Vec<String> = view.actions.iter().filter_map(|a| a["id"].as_str()).map(str::to_owned).collect();
    let props = json!({"__hasServerSearch": true, "filtering": false, "actionIds": ids});
    let empty = ui::empty("List.EmptyView", title, reason, &ids);
    finish(view, state, title, ui::node("List", props, vec![empty]))
}

pub fn field(kind: &str, id: &str, title: &str, extra: Value) -> Value {
    let mut props = json!({"id": id, "title": title});
    if let (Some(props), Some(extra)) = (props.as_object_mut(), extra.as_object()) {
        props.extend(extra.clone());
    }
    ui::node(&format!("Form.{kind}"), props, vec![])
}

pub fn note(text: &str) -> Value {
    ui::node("Form.Description", json!({"text": text}), vec![])
}

pub fn choice(id: &str, title: &str, selected: &str, options: &[(&str, &str)]) -> Value {
    let children = options
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": selected}), children)
}

/// The side panel of a row. A pair with an empty label is a separator.
pub fn panel(markdown: Option<&str>, rows: &[(String, String)]) -> Value {
    let mut props = json!({});
    if let Some(markdown) = markdown {
        props["markdown"] = json!(markdown);
    }
    let mut detail = ui::node("List.Item.Detail", props, vec![]);
    if !rows.is_empty() {
        let children = rows
            .iter()
            .map(|(label, text)| match label.is_empty() {
                true => ui::node("List.Item.Detail.Metadata.Separator", json!({}), vec![]),
                false => ui::node(
                    "List.Item.Detail.Metadata.Label",
                    json!({"title": label, "text": text}),
                    vec![],
                ),
            })
            .collect();
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), children);
    }
    detail
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The first non-empty text, or the fallback.
pub fn first<'a>(options: &[&'a str], fallback: &'a str) -> &'a str {
    options.iter().copied().find(|s| !s.trim().is_empty()).unwrap_or(fallback)
}

pub fn form_text<'a>(payload: &'a Value, id: &str) -> &'a str {
    payload["formValues"][id].as_str().unwrap_or_default()
}

pub fn form_bool(payload: &Value, id: &str) -> bool {
    let value = &payload["formValues"][id];
    value == true || value == "true"
}

/// Reads a field that may hold several words or lines, without control characters.
pub fn form_clean(payload: &Value, id: &str) -> String {
    ui::bounded(form_text(payload, id), 64 * 1024).trim().to_owned()
}

/// A coloured dot in front of a row.
pub fn dot(mut item: Value, colour: &str) -> Value {
    item["props"]["icon"] = json!({"source": "Circle", "tintColor": colour});
    item
}

pub fn preference<'a>(payload: &'a Value, name: &str) -> &'a str {
    payload["preferences"][name].as_str().unwrap_or_default().trim()
}

/// Random bytes from the operating system.
pub fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "The system could not produce random numbers")?;
    Ok(bytes)
}

pub fn random_hex() -> Result<String, String> {
    Ok(random::<16>()?.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_ride_on_the_view() {
        let reply = notify(json!({"mode": "view"}), "Done", "", true);
        assert_eq!(reply["effects"][0]["title"], "Done");
        assert_eq!(reply["mode"], "view");
    }

    #[test]
    fn a_failed_search_can_be_corrected() {
        let mut view = View::default();
        let refresh = view.action("Refresh", "refresh", Value::Null);
        let reply = search_failed(view, &mut json!({}), "Not loaded", "No answer");
        assert_eq!(reply["root"]["props"], json!({"__hasServerSearch": true, "filtering": false, "actionIds": [refresh]}));
        assert_eq!(reply["root"]["children"][0]["props"]["description"], "No answer");
    }

    #[test]
    fn random_values_differ() {
        let (a, b) = (random_hex().unwrap(), random_hex().unwrap());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}