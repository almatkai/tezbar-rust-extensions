//! What the extensions of this lane share: values from outside, screens, rows, forms and files.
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

/// 419817 becomes "419,817".
pub fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::from(if number < 0 { "-" } else { "" });
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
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

// ---- Loading ----

/// How long an answer is reused, so that going back does not load it again.
const RECENT: Duration = Duration::from_secs(600);

static CACHE: Mutex<BTreeMap<String, (Instant, Arc<Value>)>> = Mutex::new(BTreeMap::new());

/// Runs `load` unless it succeeded recently. Failures are never kept.
pub async fn cached(key: &str, fresh: bool, load: impl Future<Output = Result<Value, String>>) -> Result<Arc<Value>, String> {
    if !fresh {
        if let Ok(cache) = CACHE.lock() {
            if let Some((_, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < RECENT) {
                return Ok(data.clone());
            }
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

/// A cache key that keeps the answers for one account apart from those for another.
pub fn account_key(token: &str, rest: &str) -> String {
    let mut account = DefaultHasher::new();
    token.hash(&mut account);
    format!("{:x} {rest}", account.finish())
}

/// The rows of several pages. When a later page fails, the ones before it stay on screen.
pub struct Pages {
    pub rows: Vec<Value>,
    pub loaded: i64,
    pub more: bool,
    pub problem: Option<String>,
}

/// Loads up to `wanted` pages. `load` gets the page number, from 1, and returns
/// `{"rows": [...], "more": bool}`.
pub async fn pages<F, Fut>(wanted: i64, load: F) -> Result<Pages, String>
where
    F: Fn(i64) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    const MOST: i64 = 20;
    let mut out = Pages { rows: vec![], loaded: 0, more: true, problem: None };
    for page in 1..=wanted.clamp(1, MOST) {
        if !out.more {
            break;
        }
        match load(page).await {
            Ok(data) => {
                out.rows.extend_from_slice(list(&data["rows"]));
                out.more = data["more"] == true && page < MOST;
                out.loaded = page;
            }
            Err(reason) if page == 1 => return Err(reason),
            Err(reason) => {
                out.problem = Some(reason);
                break;
            }
        }
    }
    Ok(out)
}

impl Pages {
    /// Puts paging into the view, and a notice when the last page could not be loaded.
    pub fn attach(&self, state: &mut Value, reply: &mut Value) {
        reply["root"]["props"]["pagination"] = json!({"hasMore": self.more});
        change_top(state, &json!({"pages": self.loaded}));
        if let Some(reason) = &self.problem {
            reply["effects"] = ui::toast("Could not load more", reason, false)["effects"].clone();
        }
    }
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
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !top(state)["q"].is_string() {
                return Ok(Step::Done(sdk::unchanged()));
            }
            change_top(state, &json!({"q": ui::bounded(ui::text(payload, "searchText"), 1000), "pages": 1}));
            show(false)
        }
        "extension:load-more" => {
            let pages = wanted(state) + 1;
            change_top(state, &json!({"pages": pages}));
            show(false)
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

// ---- Rows ----

pub fn row(key: &str, title: &str, subtitle: &str, icon: &str, accessories: &[String], actions: &[String]) -> Value {
    let shown: Vec<Value> = accessories.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    let mut props = json!({"id": key, "title": title, "subtitle": subtitle, "accessories": shown, "actionIds": actions});
    if !icon.is_empty() {
        props["icon"] = json!(icon);
    }
    ui::node("List.Item", props, vec![])
}

/// A tile of a grid. Without a picture it shows `glyph`.
pub fn tile(key: &str, title: &str, subtitle: &str, image: &str, glyph: &str, actions: &[String]) -> Value {
    let content = if image.is_empty() { glyph } else { image };
    ui::node("Grid.Item", json!({"id": key, "title": title, "subtitle": subtitle, "content": content, "actionIds": actions}), vec![])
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

pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().unwrap_or_default();
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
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
        .ok_or_else(|| "Could not find your Downloads folder. Choose a folder in the extension settings.".into())
}

/// The folder from a preference, created when missing. Empty or `~/Downloads` is the real
/// Downloads folder, which the user may have moved.
pub fn save_folder(preference: &str) -> Result<PathBuf, String> {
    let folder = match preference.trim() {
        "" | "~/Downloads" => downloads()?,
        other => expand_home(other),
    };
    if !folder.is_absolute() {
        return Err("Choose a full folder path in the extension settings.".into());
    }
    std::fs::create_dir_all(&folder).map_err(|error| format!("Could not use the download folder: {error}"))?;
    Ok(folder)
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

/// Saves bytes in the user's folder under a free name.
pub async fn save(folder: &str, name: &str, extension: &str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let (folder, stem, extension) = (folder.to_owned(), safe_stem(name), extension.to_owned());
    blocking(move || {
        let folder = save_folder(&folder)?;
        let failed = |error: std::io::Error| format!("Could not save the file: {error}");
        let mut temp = NamedTempFile::new_in(&folder).map_err(failed)?;
        temp.write_all(&bytes).map_err(failed)?;
        place(temp.into_temp_path(), &folder, &stem, &extension)
    })
    .await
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

/// Downloads a picture and checks that it is one.
pub async fn fetch_picture(url: &str) -> Result<Vec<u8>, String> {
    let reply = web::Request::get(url).follow().limit(40 * 1024 * 1024).timeout(40).send().await?.success()?;
    if sniff(&reply.body).is_none() {
        return Err("That address did not return a picture".into());
    }
    Ok(reply.body)
}

/// Puts a picture on the clipboard, as a picture or as a file so that it keeps its animation.
pub async fn copy_picture(ctx: &ExtensionContext, name: &str, bytes: Vec<u8>, as_file: bool) -> Result<(), String> {
    let folder = ctx.paths.data_dir.join("clipboard");
    let stem = safe_stem(name);
    let path = blocking(move || {
        let format = sniff(&bytes).ok_or("That is not a picture")?;
        // Only the last copied picture is kept.
        let _ = std::fs::remove_dir_all(&folder);
        let path = folder.join(format!("{stem}.{format}"));
        write(&path, &bytes)?;
        Ok(path)
    })
    .await?;
    let reply = if as_file {
        ctx.host("host.clipboard.writeFiles", json!({"paths": [path]})).await?
    } else {
        ctx.host("host.clipboard.writeImage", json!({"path": path})).await?
    };
    ui::checked(reply, "Tezbar could not copy the picture")?;
    Ok(())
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

pub fn pick<T>(items: &[T]) -> Result<&T, String> {
    items.get(below(items.len())?).ok_or_else(|| "There is nothing to choose from".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_text_survive_odd_input() {
        assert_eq!((int(&json!("12")), int(&json!("n/a")), int(&json!(null))), (Some(12), None, None));
        assert_eq!([thousands(419_817), thousands(-1_000), thousands(12)], ["419,817", "-1,000", "12"]);
        assert_eq!(show(&json!("a\u{202e}b\nc")), "ab c");
        assert!(show(&json!("Кайрат ⚽ ".repeat(500))).len() <= 300);
        assert_eq!(clip("Привет, мир", 6), "Привет…");
        assert_eq!(picture(&json!("https://a.b/c(1).jpg")), "https://a.b/c%281%29.jpg");
        assert_eq!(picture(&json!("http://a.b/c.jpg")), "");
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
    fn placing_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.png"), "old").unwrap();
        let temp = NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(temp.path(), "new").unwrap();
        let placed = place(temp.into_temp_path(), dir.path(), "a", "png").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a_1.png");
        assert_eq!(std::fs::read(dir.path().join("a.png")).unwrap(), b"old");
    }

    #[test]
    fn chance_reaches_every_value_and_no_other() {
        let mut seen = [0; 5];
        for _ in 0..2000 {
            seen[below(5).unwrap()] += 1;
        }
        // Each value is expected 400 times; 250 is more than eight standard deviations away.
        assert!(seen.iter().all(|n| *n > 250), "{seen:?}");
        assert!(below(0).is_err() && pick::<u8>(&[]).is_err());
        assert_eq!(below(1), Ok(0));
    }

    #[tokio::test]
    async fn a_failing_later_page_keeps_the_first() {
        let load = |page: i64| async move {
            if page < 3 { Ok(json!({"rows": [page], "more": true})) } else { Err("down".to_owned()) }
        };
        let result = pages(5, load).await.unwrap();
        assert_eq!((result.rows, result.loaded, result.more), (vec![json!(1), json!(2)], 2, true));
        assert_eq!(result.problem.as_deref(), Some("down"));
        assert!(pages(1, |_| async { Err("down".to_owned()) }).await.is_err());
    }
}
