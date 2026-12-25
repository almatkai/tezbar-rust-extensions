//! What the extensions of this lane share: values from outside, screens, rows, forms and files.
use serde_json::{json, Value};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

// ---- Values from outside ----

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A whole number, also when a service sends it as text.
pub fn int(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// Marks that hide text or reorder it, and can disguise a file name.
fn hides(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// One clean line from a string or a number; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let kept: String = text.chars().take(1200).filter(|c| !hides(*c)).collect();
            ui::clean_line(&kept, 300)
        }
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

pub fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// The address of a picture the app can load; empty when there is none.
pub fn picture(value: &Value) -> String {
    web::safe_link(value.as_str().unwrap_or_default())
        .filter(|link| link.starts_with("https://"))
        .map(|link| link.replace('(', "%28").replace(')', "%29"))
        .unwrap_or_default()
}

/// "1 item", "2 items"
pub fn count(number: usize, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{number} {one}s") }
}

/// Whether every typed word occurs in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let all = texts.join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

pub fn checked(payload: &Value, name: &str) -> bool {
    payload["preferences"][name] == true
}

// ---- Screens ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it. A screen with a `q` key
// takes the search text.

pub enum Step {
    Show { fresh: bool },
    Verb(String, Value),
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

pub fn query(state: &Value) -> String {
    show(&top(state)["q"])
}

pub fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut()).and_then(Value::as_object_mut);
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change.iter().filter(|(key, _)| *key != "$") {
            screen.insert(key.clone(), value.clone());
        }
    }
}

pub fn push(state: &mut Value, screen: Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 16) {
        nav.push(screen);
    }
}

pub fn pop(state: &mut Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
        nav.pop();
    }
}

/// Handles everything that is the same in all extensions. `root` is the first screen.
pub async fn step(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value, root: Value) -> Result<Step, String> {
    let show = |fresh| Ok(Step::Show { fresh });
    if matches!(op, "extension:dispose-session" | "extension:refresh-session") {
        return Ok(Step::Done(sdk::unchanged()));
    }
    if op == "extension:run-command" || !state["nav"].is_array() {
        *state = json!({"nav": [root]});
        return show(false);
    }
    match op {
        "extension:search-text-changed" => {
            // Waits for a pause in typing; a newer text cancels this call.
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !top(state)["q"].is_string() {
                return Ok(Step::Done(sdk::unchanged()));
            }
            change_top(state, &json!({"q": ui::bounded(ui::text(payload, "searchText"), 1000)}));
            show(false)
        }
        "extension:load-more" => {
            Ok(Step::Verb("more".into(), Value::Null))
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(false) };
            match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
                "paste" => paste(ctx, data.as_str().unwrap_or_default()).await.map(|()| Step::Done(ui::hud("Pasted"))),
                "refresh" => show(true),
                "settings" => open_settings(ctx).await.map(Step::Done),
                "back" => {
                    pop(state);
                    show(false)
                }
                "push" => {
                    push(state, data);
                    show(false)
                }
                // Changes the screen; `$` names the key that takes the choice of a menu.
                "set" => {
                    change_top(state, &data);
                    if let (Some(key), Some(value)) = (data["$"].as_str(), chosen(payload)) {
                        change_top(state, &json!({key: value}));
                    }
                    show(false)
                }
                _ => Ok(Step::Verb(verb, data)),
            }
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

/// What was picked in the menu next to the search field, or typed in a field that reports changes.
pub fn chosen(payload: &Value) -> Option<String> {
    Some(ui::bounded(payload["formValues"]["value"].as_str()?, 8000))
}

/// A menu next to the search field. Its choice arrives as `verb`; see `chosen`.
pub fn menu(view: &mut ui::View, tooltip: &str, selected: &str, verb: &str, data: Value, options: &[(String, String)]) -> Value {
    let action = view.callback(verb, data);
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": action}), rows)
}

pub fn options(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(value, title)| ((*value).to_owned(), (*title).to_owned())).collect()
}

/// Completes a screen: Back, and how it reacts to typing.
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value) -> Value {
    let nav = list(&state["nav"]);
    let deep = nav.len() > 1;
    let rows = root["type"] == "List" || root["type"] == "Grid";
    let takes_text = nav.last().is_some_and(|screen| screen["q"].is_string());
    if rows && (takes_text || deep) {
        // Left alone the app would hide the rows that do not contain the search text.
        root["props"]["filtering"] = json!(false);
        root["props"]["__hasServerSearch"] = json!(true);
    }
    if rows && takes_text {
        root["props"]["searchText"] = nav.last().map_or(Value::Null, |screen| screen["q"].clone());
    }
    if deep {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A screen with one message and no rows.
pub fn notice(state: &mut Value, view: ui::View, title: &str, text: &str, actions: &[String], accessory: Option<Value>) -> Value {
    let mut props = json!({"actionIds": actions});
    if let Some(accessory) = accessory {
        props["searchBarAccessory"] = accessory;
    }
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root)
}

/// The answer when a screen could not be loaded.
pub fn failed(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if reason.contains("settings") {
        actions.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    notice(state, view, title, reason, &actions, None)
}

/// Asks for a key or token that is not set, or that the service rejected.
pub fn needs_key(state: &mut Value, title: &str, text: &str, page: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("Get One in the Browser", "open", page),
        view.action("Refresh", "refresh", Value::Null),
    ];
    notice(state, view, title, text, &actions, None)
}

/// The reply with a notice on top.
pub fn say(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title}]);
    reply
}

pub fn warn(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "failure", "title": title}]);
    reply
}

/// An action whose id stays the same while a list is redrawn every second, so that a key press
/// between two drawings is not lost.
pub fn steady(view: &mut ui::View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let data = data.into();
    let mut hasher = DefaultHasher::new();
    data.to_string().hash(&mut hasher);
    let id = format!("{verb}-{:016x}", hasher.finish());
    let known = view.routes.insert(id.clone(), json!({"verb": verb, "data": data})).is_some();
    if !known {
        view.actions.push(json!({"kind": "action", "id": id, "title": title}));
    }
    id
}

// ---- Rows ----

pub fn row(key: &str, title: &str, subtitle: &str, icon: &str, accessories: &[String], actions: &[String]) -> Value {
    let shown: Vec<Value> = accessories.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    let mut props = json!({"id": key, "title": title, "subtitle": subtitle, "accessories": shown, "actionIds": actions});
    if !icon.is_empty() {
        props["icon"] = json!(icon);
    }
    ui::node("List.Item", props, vec![])
}

/// Label rows for a metadata panel; empty values are left out. `kind` is "Detail" or
/// "List.Item.Detail".
pub fn labels(kind: &str, pairs: &[(&str, String)]) -> Vec<Value> {
    pairs
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(title, text)| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
        .collect()
}

/// A row of tags, or nothing when there are none.
pub fn tags(kind: &str, title: &str, texts: &[String]) -> Option<Value> {
    let item = format!("{kind}.Metadata.TagList.Item");
    let items: Vec<Value> = texts.iter().take(30).map(|text| ui::node(&item, json!({"text": text}), vec![])).collect();
    (!items.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), items))
}

/// What the panel beside a list row is called in the names of its nodes.
pub const ASIDE: &str = "List.Item.Detail";

/// Adds the panel beside a row, for a list with `isShowingDetail`.
pub fn aside(row: &mut Value, markdown: &str, metadata: Vec<Value>) {
    let mut panel = ui::node(ASIDE, json!({"markdown": markdown}), vec![]);
    if !metadata.is_empty() {
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), metadata);
    }
    row["children"] = json!([panel]);
}

/// A page of markdown with a metadata panel.
pub fn detail(markdown: &str, metadata: Vec<Value>, actions: &[String]) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    root
}

// ---- Forms ----

pub fn field(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(&format!("Form.{kind}"), json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

pub fn choice(id: &str, title: &str, value: &str, options: &[(&str, &str)]) -> Value {
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), rows)
}

pub fn remark(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

pub fn form(actions: &[String], fields: Vec<Value>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), fields)
}

/// What was entered in a field, trimmed.
pub fn entered(payload: &Value, id: &str) -> String {
    ui::bounded(ui::text(&payload["formValues"], id), 100_000).trim().to_owned()
}

/// The one file chosen in a file field.
pub fn picked(payload: &Value, id: &str) -> Option<PathBuf> {
    let value = &payload["formValues"][id];
    let path = value.as_str().or_else(|| value[0].as_str())?;
    (!path.is_empty()).then(|| PathBuf::from(path))
}

// ---- Host calls ----

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the app")?;
    Ok(())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

pub async fn reveal(ctx: &ExtensionContext, path: &Path) -> Result<(), String> {
    let reply = ctx.host("host.shell.reveal", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not show that file")?;
    Ok(())
}

/// Puts the app out of the way. Not being able to is no failure of the action before it.
pub async fn hide(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
}

// ---- Order by use ----
//
// Every use adds one point, and points lose half of their worth in a week.

const VISITS: &str = "visits";

fn worth(record: &Value, time: i64) -> f64 {
    let age = time.saturating_sub(int(&record["at"]).unwrap_or(0)).max(0);
    let weeks = i32::try_from(age / 3600).map_or(f64::MAX, f64::from) / (24.0 * 7.0);
    record["points"].as_f64().filter(|points| points.is_finite()).unwrap_or(0.0) * 0.5f64.powf(weeks)
}

pub async fn visits(ctx: &ExtensionContext) -> Value {
    // Only the order depends on this.
    sdk::read_store(ctx, VISITS).await.unwrap_or_default()
}

/// How much something was used lately; zero when never.
pub fn rank(visits: &Value, key: &str) -> f64 {
    worth(&visits[key], now())
}

/// Counts a use. A failure only affects the order.
pub async fn visit(ctx: &ExtensionContext, key: &str) {
    let key = key.to_owned();
    let _ = sdk::update_store(ctx, VISITS, move |store| {
        let time = now();
        let points = worth(&store[key.as_str()], time) + 1.0;
        if let Some(store) = store.as_object_mut() {
            store.insert(key, json!({"points": points, "at": time}));
        }
        Ok(())
    })
    .await;
}

pub async fn forget_visits(ctx: &ExtensionContext, keys: Vec<String>) -> Result<(), String> {
    sdk::update_store(ctx, VISITS, move |store| {
        if let Some(store) = store.as_object_mut() {
            store.retain(|key, _| !keys.contains(key));
        }
        Ok(())
    })
    .await?;
    Ok(())
}

// ---- Files ----

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Runs file and image work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

/// Replaces a file in one step.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("Invalid path")?;
    let save = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(bytes)?;
        temp.persist(path)?;
        Ok(())
    };
    save().map_err(|error| format!("Could not save the file: {error}"))
}

// ---- Chance ----

/// A whole number below `limit` from the system's cryptographic random source, all equally likely.
pub fn below(limit: usize) -> Result<usize, String> {
    let limit = u64::try_from(limit).ok().filter(|n| *n > 0).ok_or("There is nothing to choose from")?;
    // Numbers above the last full multiple of `limit` would favour small results.
    let fair = u64::MAX - u64::MAX % limit;
    loop {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
        let number = u64::from_le_bytes(bytes);
        if number < fair {
            return usize::try_from(number % limit).map_err(|_| "The system's random source is not available".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_text_survive_odd_input() {
        assert_eq!((int(&json!("12")), int(&json!("n/a")), int(&json!(null))), (Some(12), None, None));
        assert_eq!(show(&json!("a\u{202e}b\nc")), "ab c");
        assert!(show(&json!("Кайрат ⚽ ".repeat(500))).len() <= 300);
        assert_eq!(clip("Привет, мир", 6), "Привет…");
        assert_eq!(picture(&json!("https://a.b/c(1).jpg")), "https://a.b/c%281%29.jpg");
        assert_eq!(picture(&json!("http://a.b/c.jpg")), "");
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
    }

    #[test]
    fn points_lose_their_worth() {
        let record = json!({"points": 4.0, "at": 1000});
        assert_eq!((worth(&record, 1000), worth(&record, 0), worth(&json!(null), 5)), (4.0, 4.0, 0.0));
        assert!((worth(&record, 1000 + 7 * 86_400) - 2.0).abs() < 1e-9);
        assert_eq!(worth(&record, i64::MAX), 0.0);
        assert_eq!(worth(&json!({"points": "x", "at": []}), 5), 0.0);
    }

    #[test]
    fn steady_actions_keep_their_id_and_appear_once() {
        let mut view = ui::View::default();
        let first = steady(&mut view, "Copy", "code", "a");
        assert_eq!(steady(&mut view, "Copy", "code", "a"), first);
        assert_ne!(steady(&mut view, "Copy", "code", "b"), first);
        assert_eq!(view.actions.len(), 2);
    }

    #[test]
    fn chance_reaches_every_value_and_no_other() {
        let mut seen = [0; 5];
        for _ in 0..2000 {
            seen[below(5).unwrap()] += 1;
        }
        // Each value is expected 400 times; 250 is more than eight standard deviations away.
        assert!(seen.iter().all(|n| *n > 250), "{seen:?}");
        assert!(below(0).is_err());
    }
}
