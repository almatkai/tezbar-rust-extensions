//! What the thirteen extensions of this lane share: host calls, view shells, stored data,
//! downloaded word lists and small text tools.
use serde_json::{json, Value};
use std::{collections::HashMap, io::Write, sync::{Arc, Mutex}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The array under `key`, created when it is missing or something else.
pub fn array<'a>(data: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    if !data[key].is_array() {
        data[key] = json!([]);
    }
    match &mut data[key] {
        Value::Array(items) => items,
        _ => unreachable!("an array was stored just now"),
    }
}

/// Changes a store and hands back what the change returned. An error writes nothing.
pub async fn change<T: Send + 'static>(
    ctx: &ExtensionContext,
    store: &str,
    edit: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::channel();
    sdk::update_store(ctx, store, move |data| {
        let _ = send.send(edit(data)?);
        Ok(())
    })
    .await?;
    receive.recv().map_err(|_| "The data could not be saved".into())
}

/// A preference as trimmed text. The preferences are kept in `state["prefs"]`.
pub fn pref<'a>(state: &'a Value, key: &str) -> &'a str {
    ui::text(&state["prefs"], key).trim()
}

pub fn on(state: &Value, key: &str) -> bool {
    state["prefs"][key] == true
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title,
        "message": message,
        "buttons": ["Cancel", button],
        "cancelId": 0,
        "defaultId": 0,
        "type": "warning",
        "primaryAction": {"title": button, "style": "destructive"},
    });
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

/// Selected text, or nothing when the focused program has no selection or does not share it.
pub async fn selection(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await;
    reply.ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default()
}

/// The actions every extension offers in the same way. `None` for any other verb.
pub async fn basic(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "paste" => paste(ctx, text).await,
        "open" => ui::open_url(ctx, text).await,
        "settings" => settings(ctx).await,
        _ => return None,
    })
}

async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the active app")?;
    Ok(ui::hud("Pasted"))
}

pub fn finish(view: View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_toast(mut reply: Value, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(message, "", success)["effects"].take();
    reply
}

/// Ctrl on Windows, Cmd on macOS, optionally with Shift.
pub fn shortcut(view: &mut View, id: &str, shift: bool, key: &str) {
    let mut modifiers = vec![if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }];
    if shift {
        modifiers.push("shift");
    }
    if let Some(action) = view.actions.iter_mut().find(|action| action["id"] == id) {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

/// A list whose rows the extension filters itself.
pub fn search_list(query: &str, placeholder: &str, rows: Vec<Value>) -> Value {
    ui::node(
        "List",
        json!({
            "searchText": query,
            "searchBarPlaceholder": placeholder,
            "filtering": false,
            "__hasServerSearch": true,
        }),
        rows,
    )
}

pub fn empty(title: &str, description: &str, actions: &[String]) -> Value {
    ui::empty("List.EmptyView", title, description, actions)
}

/// What went wrong, with Try Again. Problems the settings can fix also open them.
pub fn trouble(view: &mut View, title: &str, error: &str) -> Value {
    let actions = remedies(view, error);
    empty(title, error, &actions)
}

/// The same as a row, for a list that still has something to show.
pub fn trouble_row(view: &mut View, title: &str, error: &str) -> Value {
    let mut row = ui::list_item("trouble", title, "", None, remedies(view, error));
    with_detail(&mut row, &paragraphs(error));
    row
}

fn remedies(view: &mut View, error: &str) -> Vec<String> {
    let mut actions = vec![view.action("Try Again", "retry", Value::Null)];
    if error.contains("settings") {
        actions.insert(0, view.action("Open Extension Settings", "settings", Value::Null));
    }
    actions
}

pub fn detail(markdown: &str, actions: &[String]) -> Value {
    ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
}

/// A page with a plain heading and text. Neither is read as Markdown.
pub fn page(title: &str, body: &str, actions: &[String]) -> Value {
    detail(&format!("# {}\n\n{}", ui::escape_markdown(title), paragraphs(body)), actions)
}

/// Plain text for a Markdown view: nothing in it is markup, and its line breaks stay.
pub fn paragraphs(text: &str) -> String {
    ui::escape_markdown(text.trim_end()).replace('\n', "  \n")
}

/// Gives a row a side panel with text.
pub fn with_detail(row: &mut Value, markdown: &str) {
    row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
}

/// Gives a row a side panel with a table of facts.
pub fn with_facts(row: &mut Value, facts: Vec<Value>) {
    let mut panel = ui::node("List.Item.Detail", json!({}), vec![]);
    panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts);
    row["children"] = json!([panel]);
}

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

pub fn tags<'a>(kind: &str, title: &str, texts: impl Iterator<Item = &'a str>) -> Value {
    let tag = format!("{kind}.Metadata.TagList.Item");
    let children = texts.map(|text| ui::node(&tag, json!({"text": text}), vec![])).collect();
    ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), children)
}

pub fn field(kind: &str, id: &str, title: &str, mut props: Value) -> Value {
    props["id"] = json!(id);
    props["title"] = json!(title);
    ui::node(&format!("Form.{kind}"), props, vec![])
}

/// A dropdown field from (value, title) pairs.
pub fn choice<'a>(id: &str, title: &str, value: &str, options: impl Iterator<Item = (&'a str, &'a str)>) -> Value {
    let mut node = field("Dropdown", id, title, json!({"value": value}));
    let options = options.map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    node["children"] = options.collect();
    node
}

pub fn form(actions: &[String], fields: Vec<Value>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), fields)
}

pub fn back(view: &mut View, root: &mut Value) {
    root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
}

/// Starts another screen with its own search. An extension cannot clear the search field, so
/// text that was typed on the last screen is kept aside and ignored.
pub fn turn(state: &mut Value) {
    state["stale"] = state["typed"].clone();
    state["query"] = json!("");
}

/// Reads the search field into `state["query"]`, without text left over from another screen.
pub fn typed(payload: &Value, state: &mut Value, max_bytes: usize) {
    let typed = ui::clean_line(ui::text(payload, "searchText"), max_bytes);
    let stale = ui::text(state, "stale");
    let own = if stale.is_empty() { None } else { typed.strip_prefix(stale).map(|text| text.trim().to_owned()) };
    if own.is_none() {
        state["stale"] = json!("");
    }
    state["query"] = json!(own.unwrap_or_else(|| typed.clone()));
    state["typed"] = json!(typed);
}

/// The text of an HTML fragment. Line-breaking tags become line breaks.
pub fn html_text(html: &str) -> String {
    let html = html.replace("<br/>", "\n").replace("<br />", "\n").replace("<br>", "\n");
    scraper::Html::parse_fragment(&html).root_element().text().collect()
}

pub fn contains(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(&query.trim().to_lowercase())
}

pub fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// 1234567 becomes 1,234,567.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn new_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        return format!("{:032x}", now());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn md5(text: &str) -> String {
    use md5::{Digest, Md5};
    Md5::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A public data file of a fixed version: downloaded once, then read from the extension's folder.
pub async fn cached(ctx: &ExtensionContext, file: &str, url: &str) -> Result<Arc<Value>, String> {
    static MEMORY: Mutex<Option<HashMap<String, Arc<Value>>>> = Mutex::new(None);
    let memory = || MEMORY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(found) = memory().as_ref().and_then(|files| files.get(file)) {
        return Ok(found.clone());
    }
    let path = ctx.paths.data_dir.join(file);
    let stored = path.clone();
    let stored = tokio::task::spawn_blocking(move || serde_json::from_slice(&std::fs::read(stored).ok()?).ok());
    let value: Value = match stored.await.ok().flatten() {
        Some(value) => value,
        None => {
            let reply = web::Request::get(url).follow().timeout(60).limit(8 * 1024 * 1024).send().await?.success()?;
            let value = reply.json()?;
            // Without the stored copy the next start downloads the file again.
            let _ = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                let folder = path.parent().unwrap_or(std::path::Path::new("."));
                std::fs::create_dir_all(folder)?;
                let mut temp = tempfile::NamedTempFile::new_in(folder)?;
                temp.write_all(&reply.body)?;
                temp.persist(path)?;
                Ok(())
            })
            .await;
            value
        }
    };
    let value = Arc::new(value);
    memory().get_or_insert_default().insert(file.to_owned(), value.clone());
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_of_another_screen_is_ignored() {
        let mut state = json!({});
        typed(&json!({"searchText": "дом 😀"}), &mut state, 100);
        assert_eq!(state["query"], "дом 😀");
        turn(&mut state);
        for (field, query) in [("дом 😀", ""), ("дом 😀 кот", "кот"), ("дом", "дом"), ("дом 😀", "дом 😀")] {
            typed(&json!({"searchText": field}), &mut state, 100);
            assert_eq!(state["query"], query, "{field}");
        }
        typed(&json!({"searchText": "ж".repeat(9000)}), &mut state, 100);
        assert!(ui::text(&state, "query").len() <= 100);
    }

    #[test]
    fn plain_text_stays_plain_and_keeps_its_lines() {
        assert_eq!(paragraphs("a*b\nc\n\nd\n"), "a\\*b  \nc  \n  \nd");
        assert_eq!((capitalize("élan"), capitalize(""), capitalize("ß")), ("Élan".into(), String::new(), "SS".into()));
        assert_eq!([0, 999, 1000, 1_234_567].map(grouped), ["0", "999", "1,000", "1,234,567"]);
        assert_eq!(md5("abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn a_problem_with_settings_offers_them() {
        let titles = |error: &str| {
            let mut view = View::default();
            trouble(&mut view, "Failed", error);
            view.actions.len()
        };
        assert_eq!((titles("Offline"), titles("Check the key in the extension settings.")), (1, 2));
    }
}
