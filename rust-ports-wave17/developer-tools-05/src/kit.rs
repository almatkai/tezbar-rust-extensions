//! Small helpers shared by the extensions of this lane.
use serde_json::{json, Value};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Rows shown at once. A longer list is narrowed by typing.
pub const PAGE: usize = 100;

pub fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    ui::checked(ctx.host(method, params).await?, "Tezbar could not do that")
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    effect(ctx, "host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    effect(ctx, "host.shell.reveal", json!({"path": path})).await?;
    Ok(sdk::unchanged())
}

/// Opens a file with the program the system uses for it.
pub async fn open_file(ctx: &ExtensionContext, path: &str) -> CoreResult {
    effect(ctx, "host.shell.open", json!({"target": path})).await?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": title, "detail": detail, "buttons": ["Cancel", button], "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1)
}

/// The view with a short notice on top of it.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    let effects = ui::toast(text, "", success)["effects"].take();
    if let Some(reply) = reply.as_object_mut() {
        reply.insert("effects".into(), effects);
    }
    reply
}

/// Sets a property of a node made here.
pub fn set(node: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(props) = node.get_mut("props").and_then(Value::as_object_mut) {
        props.insert(key.into(), value.into());
    }
}

/// A list that does its own searching, so text typed in an earlier screen cannot hide its rows.
pub fn list(placeholder: &str, rows: Vec<Value>) -> Value {
    ui::node("List", json!({"searchBarPlaceholder": placeholder, "__hasServerSearch": true, "filtering": false}), rows)
}

pub fn nothing(title: &str, detail: &str, actions: &[String]) -> Value {
    ui::empty("List.EmptyView", title, detail, actions)
}

pub fn row(id: &str, title: &str, subtitle: &str, icon: &str, notes: &[&str], actions: Vec<String>) -> Value {
    let mut item = ui::list_item(id, title, subtitle, None, actions);
    set(&mut item, "icon", icon);
    set(&mut item, "accessories", notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": n})).collect::<Vec<_>>());
    item
}

pub fn detail(markdown: &str, actions: &[String]) -> Value {
    ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
}

/// Named facts beside a detail text. Empty ones are left out.
pub fn with_facts(mut root: Value, facts: &[(&str, String)]) -> Value {
    let rows = facts.iter().filter(|(_, text)| !text.is_empty());
    let rows = rows.map(|(title, text)| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])).collect();
    if let Some(root) = root.as_object_mut() {
        root.insert("metadata".into(), ui::node("Detail.Metadata", json!({}), rows));
    }
    root
}

pub fn field(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(kind, json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

pub fn checkbox(id: &str, label: &str, value: bool) -> Value {
    ui::node("Form.Checkbox", json!({"id": id, "label": label, "defaultValue": value}), vec![])
}

/// A dropdown of a form; `options` are pairs of value and title.
pub fn choice(id: &str, title: &str, value: &str, options: &[(String, String)]) -> Value {
    let item = |(value, title): &(String, String)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), options.iter().map(item).collect())
}

pub fn note(text: &str) -> Value {
    ui::node("Form.Description", json!({"text": text}), vec![])
}

pub fn form(fields: Vec<Value>, actions: &[String]) -> Value {
    ui::node("Form", json!({"actionIds": actions}), fields)
}

/// Every typed word occurs somewhere in the text.
pub fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// A code block that text containing back-ticks cannot leave.
pub fn fence(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}\n{}\n{ticks}", text.trim_end())
}

pub fn back(view: &mut View, root: &mut Value) {
    let id = view.callback("back", Value::Null);
    set(root, "backActionId", id);
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work stopped unexpectedly".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_blocks_hold_text_with_back_ticks() {
        assert_eq!(fence("a\n"), "```\na\n```");
        assert_eq!(fence("x ```` y"), "`````\nx ```` y\n`````");
        assert_eq!(fence(""), "```\n\n```");
    }

    #[test]
    fn search_ignores_case_and_order() {
        assert!(matches("КОД my", "My код"));
        assert!(matches(" ", ""));
        assert!(!matches("🚀", "My код"));
    }

    #[test]
    fn facts_without_text_are_left_out() {
        let root = with_facts(detail("x", &[]), &[("A", "1".into()), ("B", String::new())]);
        assert_eq!(root["metadata"]["children"].as_array().map(Vec::len), Some(1));
        let mut wrong = json!("text");
        set(&mut wrong, "a", 1);
        assert_eq!((wrong, with_notice(json!(null), "x", true)), (json!("text"), Value::Null));
    }
}
