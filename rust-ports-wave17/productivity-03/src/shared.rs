//! What the extensions of this lane share: values from outside, screens, rows, forms, files, pages.
use crate::places;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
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

/// A key that goes into a header or an address, or nothing when it is missing or cannot be one.
pub fn key(payload: &Value, name: &str) -> Option<String> {
    Some(preference(payload, name)).filter(|key| !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| (0x21..=0x7e).contains(&b)))
}

/// Runs `load` unless it succeeded in the last minutes. Failures are never kept.
pub async fn cached(key: &str, fresh: bool, load: impl Future<Output = Result<Value, String>>) -> Result<Arc<Value>, String> {
    static CACHE: Mutex<BTreeMap<String, (Instant, Arc<Value>)>> = Mutex::new(BTreeMap::new());
    const RECENT: Duration = Duration::from_secs(300);
    if !fresh {
        if let Ok(cache) = CACHE.lock() {
            if let Some((_, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < RECENT) {
                return Ok(data.clone());
            }
        }
    }
    let data = Arc::new(load.await?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|_, (at, _)| at.elapsed() < RECENT);
        if cache.len() >= 40 {
            cache.clear();
        }
        cache.insert(key.to_owned(), (Instant::now(), data.clone()));
    }
    Ok(data)
}

/// A cache key that keeps the answers for one account apart from those for another.
pub fn account_key(token: &str, rest: &str) -> String {
    let mut account = DefaultHasher::new();
    token.hash(&mut account);
    format!("{:x} {rest}", account.finish())
}

/// Makes the action added last look dangerous.
pub fn danger(view: &mut ui::View) {
    if let Some(action) = view.actions.last_mut().and_then(Value::as_object_mut) {
        action.insert("style".into(), json!("destructive"));
    }
}

/// Changes a list in the extension's own store.
pub async fn change_list(
    ctx: &ExtensionContext,
    store: &str,
    key: &'static str,
    change: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static,
) -> CoreResult {
    let saved = sdk::update_store(ctx, store, move |saved| {
        let mut rows = list(&saved[key]).to_vec();
        change(&mut rows)?;
        if let Some(saved) = saved.as_object_mut() {
            saved.insert(key.into(), Value::Array(rows));
        }
        Ok(())
    });
    saved.await.map_err(|_| "Could not save the change on this computer".into())
}

/// The address of a server the user runs, without a slash at the end.
pub fn server(raw: &str) -> Result<String, String> {
    const WRONG: &str = "The server address in the settings is not valid. Enter it with http:// or https://.";
    let address = web::safe_link(raw).ok_or(WRONG)?;
    if address.contains(['?', '#']) {
        return Err(WRONG.into());
    }
    Ok(address.trim_end_matches('/').to_owned())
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

/// The reply with a notice on top.
pub fn say(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title}]);
    reply
}

pub fn warn(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "failure", "title": title}]);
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

/// Label rows for a metadata panel; empty values are left out. `kind` is "Detail" or
/// "List.Item.Detail".
pub fn labels(kind: &str, pairs: &[(&str, String)]) -> Vec<Value> {
    pairs
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(title, text)| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
        .collect()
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

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

// ---- Files ----

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Runs file and image work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = places::home().unwrap_or_default();
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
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

/// Writes a new file under the first free name; never replaces a file.
pub fn create(dir: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let failed = |error: std::io::Error| format!("Could not save the file: {error}");
    std::fs::create_dir_all(dir).map_err(failed)?;
    for attempt in 1..1000 {
        let suffix = if attempt == 1 { String::new() } else { format!(" {attempt}") };
        let target = dir.join(format!("{stem}{suffix}.{extension}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut file) => return file.write_all(bytes).map(|()| target).map_err(failed),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed(error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

/// The usual extension for the picture format, from its first bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => return None,
    })
}

// ---- Web pages ----

/// The text of a page in the encoding that the server or the page itself names.
pub fn decode(body: &[u8], content_type: Option<&str>) -> String {
    let label = |text: &str| {
        let lower = text.to_ascii_lowercase();
        let rest = lower.split_once("charset=")?.1.trim_start_matches(['"', '\'', ' ']).to_owned();
        let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || "-_:".contains(*c)).collect();
        encoding_rs::Encoding::for_label(name.as_bytes())
    };
    let start = String::from_utf8_lossy(body.get(..2048).unwrap_or(body)).into_owned();
    let encoding = content_type.and_then(label).or_else(|| label(&start)).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

/// Loads a web page as text.
pub async fn page(url: &str, seconds: u64) -> Result<String, String> {
    let request = web::Request::get(url).follow().allow_http().timeout(seconds).limit(8 * 1024 * 1024);
    let reply = request.header("Accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.5").send().await?;
    if !reply.ok() {
        return Err(format!("The page answered with HTTP {}", reply.status));
    }
    let kind = reply.header("content-type").map(str::to_owned);
    if kind.as_deref().is_some_and(|kind| !kind.contains("html") && !kind.contains("text") && !kind.contains("xml")) {
        return Err("That address is not a web page".into());
    }
    Ok(decode(&reply.body, kind.as_deref()))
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
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
    }

    #[test]
    fn hostile_names_become_plain_file_names() {
        for (raw, expected) in [
            ("../../Windows/evil", "_.._Windows_evil"),
            ("..", "file"),
            ("", "file"),
            ("con", "_con"),
            ("a:b?", "a_b_"),
            ("закат 🌅. ", "закат 🌅"),
            ("photo\u{202e}gpj", "photogpj"),
        ] {
            assert_eq!(safe_stem(raw), expected, "{raw:?}");
        }
        assert!(safe_stem(&"ж".repeat(5000)).len() <= 120);
    }

    #[test]
    fn a_new_file_never_replaces_another() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("новая");
        assert_eq!(create(&folder, "a", "md", b"old").unwrap().file_name().unwrap(), "a.md");
        assert_eq!(create(&folder, "a", "md", b"new").unwrap().file_name().unwrap(), "a 2.md");
        assert_eq!(std::fs::read(folder.join("a.md")).unwrap(), b"old");
    }

    #[test]
    fn pages_in_old_encodings_are_readable() {
        let (cyrillic, _, _) = encoding_rs::WINDOWS_1251.encode("<title>Привет</title>");
        assert_eq!(decode(&cyrillic, Some("text/html; charset=windows-1251")), "<title>Привет</title>");
        let page = [&b"<meta charset=\"windows-1251\">"[..], &cyrillic].concat();
        assert!(decode(&page, Some("text/html")).ends_with("<title>Привет</title>"));
        assert_eq!(decode("Қазақ".as_bytes(), None), "Қазақ");
        assert_eq!(decode(b"a", Some("text/html; charset=nonsense")), "a");
    }
}