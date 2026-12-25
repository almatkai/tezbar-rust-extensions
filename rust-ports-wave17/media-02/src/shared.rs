//! What the extensions of this lane share: values from outside, screens, rows, forms and files.
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempPath};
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

/// One clean line of at most 300 bytes.
pub fn line(text: &str) -> String {
    let kept: String = text.chars().take(1200).filter(|c| !hides(*c)).collect();
    ui::clean_line(&kept, 300)
}

/// One clean line from a string or a number; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => line(text),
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
pub fn picture(raw: &str) -> String {
    web::safe_link(raw)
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

// ---- Loading ----

/// How long an answer is reused, so that going back does not load it again.
const RECENT: Duration = Duration::from_secs(600);

static CACHE: Mutex<BTreeMap<String, (Instant, Arc<Value>)>> = Mutex::new(BTreeMap::new());

/// Runs `load` unless it succeeded recently. Failures are never kept.
pub async fn cached(key: &str, fresh: bool, load: impl Future<Output = Result<Value, String>>) -> Result<Arc<Value>, String> {
    cached_for(key, if fresh { Duration::ZERO } else { RECENT }, load).await
}

pub async fn cached_for(key: &str, age: Duration, load: impl Future<Output = Result<Value, String>>) -> Result<Arc<Value>, String> {
    if let Ok(cache) = CACHE.lock() {
        if let Some((_, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < age) {
            return Ok(data.clone());
        }
    }
    let data = Arc::new(load.await?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key.to_owned(), (Instant::now(), data.clone()));
        while cache.len() > 40 {
            let oldest = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone());
            match oldest {
                Some(key) => cache.remove(&key),
                None => break,
            };
        }
    }
    Ok(data)
}

// ---- Private files ----

/// Changes one key of a small settings file.
pub async fn remember(ctx: &ExtensionContext, name: &str, key: &str, value: Value) -> Result<(), String> {
    let key = key.to_owned();
    sdk::update_store(ctx, name, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        if let Some(store) = store.as_object_mut() {
            store.insert(key, value);
        }
        Ok(())
    })
    .await
    .map(|_| ())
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

pub fn wanted(state: &Value) -> i64 {
    int(&top(state)["pages"]).unwrap_or(1)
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
            tokio::time::sleep(Duration::from_millis(250)).await;
            if !top(state)["q"].is_string() {
                return Ok(Step::Done(sdk::unchanged()));
            }
            change_top(state, &json!({"q": ui::bounded(ui::text(payload, "searchText"), 1000), "pages": 1}));
            show(false)
        }
        "extension:load-more" => {
            let pages = wanted(state).saturating_add(1);
            change_top(state, &json!({"pages": pages}));
            show(false)
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(false) };
            match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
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

/// What was picked in the menu next to the search field.
pub fn chosen(payload: &Value) -> Option<String> {
    Some(ui::bounded(payload["formValues"]["value"].as_str()?, 1000))
}

/// A menu next to the search field. Its choice arrives as `verb`; see `chosen`.
pub fn menu(view: &mut ui::View, tooltip: &str, selected: &str, verb: &str, data: Value, options: &[(&str, &str)]) -> Value {
    let action = view.callback(verb, data);
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": action}), rows)
}

/// Completes a screen: Back, and how it reacts to typing.
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value) -> Value {
    let nav = list(&state["nav"]);
    let deep = nav.len() > 1;
    let rows = root["type"] == "List" || root["type"] == "Grid";
    let takes_text = nav.last().is_some_and(|screen| screen["q"].is_string());
    if rows && takes_text {
        // Left alone the app would hide the rows that do not contain the search text.
        root["props"]["filtering"] = json!(false);
        root["props"]["__hasServerSearch"] = json!(true);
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
pub fn failed(state: &mut Value, mut view: ui::View, title: &str, reason: &str, accessory: Option<Value>) -> Value {
    let refresh = view.action("Refresh", "refresh", Value::Null);
    notice(state, view, title, reason, &[refresh], accessory)
}

/// The reply with a notice on top.
pub fn say(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title}]);
    reply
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

pub fn label(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

/// A link row of a metadata panel, or a plain label when the address cannot be opened.
pub fn link(title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => ui::node("Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![]),
        None => label(title, text),
    }
}

/// A row of tags, or nothing when there are none.
pub fn tags(title: &str, texts: &[String]) -> Option<Value> {
    let tag = |text: &String| ui::node("Detail.Metadata.TagList.Item", json!({"text": text}), vec![]);
    let items: Vec<Value> = texts.iter().take(30).map(tag).collect();
    (!items.is_empty()).then(|| ui::node("Detail.Metadata.TagList", json!({"title": title}), items))
}

/// A page of markdown with a metadata panel.
pub fn detail(markdown: &str, metadata: Vec<Value>, actions: &[String]) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    root
}

// ---- Host calls ----

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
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

// ---- Files ----

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

#[cfg(feature = "fixture-network")]
fn downloads() -> Result<PathBuf, String> {
    let folder = std::env::var_os("TEZBAR_W17_DOWNLOADS").ok_or("The test gave no download folder")?;
    Ok(PathBuf::from(folder))
}

#[cfg(not(feature = "fixture-network"))]
fn downloads() -> Result<PathBuf, String> {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .ok_or_else(|| "Could not find your Downloads folder".into())
}

/// Turns any text into one plain file name without an extension.
pub fn safe_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !hides(*c))
        .map(|c| if "<>:\"|?*/\\".contains(c) { '_' } else { c })
        .collect();
    let cleaned = ui::bounded(&cleaned, 120);
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let device = cleaned.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |prefix: &str| device.strip_prefix(prefix).is_some_and(|rest| rest.chars().count() == 1);
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return format!("_{cleaned}");
    }
    if cleaned.is_empty() { "file".into() } else { cleaned.to_owned() }
}

/// Moves a finished temporary file into `dir` under the first free name; never replaces a file.
pub fn place(mut temp: TempPath, dir: &Path, stem: &str, extension: &str) -> Result<PathBuf, String> {
    for attempt in 0..1000 {
        let suffix = if attempt == 0 { String::new() } else { format!("_{attempt}") };
        let target = dir.join(format!("{stem}{suffix}.{extension}"));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(format!("Could not save the file: {}", error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

/// Saves bytes in the Downloads folder under a free name.
pub async fn save(name: &str, extension: &'static str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let stem = safe_stem(name);
    blocking(move || {
        let failed = |error: std::io::Error| format!("Could not save the file: {error}");
        let folder = downloads()?;
        std::fs::create_dir_all(&folder).map_err(failed)?;
        let mut temp = NamedTempFile::new_in(&folder).map_err(failed)?;
        temp.write_all(&bytes).map_err(failed)?;
        place(temp.into_temp_path(), &folder, &stem, extension)
    })
    .await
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
        assert_eq!(picture("https://a.b/c(1).jpg"), "https://a.b/c%281%29.jpg");
        assert_eq!((picture("http://a.b/c.jpg"), picture("")), (String::new(), String::new()));
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
        assert_eq!([count(1, "game"), count(0, "game")], ["1 game", "0 games"]);
    }

    #[test]
    fn hostile_names_become_plain_file_names() {
        for (raw, expected) in [("../../Windows/evil", "_.._Windows_evil"), ("..", "file"), ("", "file"), ("con", "_con"), ("закат 🌅. ", "закат 🌅")] {
            assert_eq!(safe_stem(raw), expected, "{raw:?}");
        }
        assert!(safe_stem(&"ж".repeat(5000)).len() <= 120);
    }

    #[test]
    fn placing_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.svg"), "old").unwrap();
        let temp = NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(temp.path(), "new").unwrap();
        let placed = place(temp.into_temp_path(), dir.path(), "a", "svg").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a_1.svg");
        assert_eq!(std::fs::read(dir.path().join("a.svg")).unwrap(), b"old");
    }
}
