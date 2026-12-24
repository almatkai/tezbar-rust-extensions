//! What the ten extensions of this lane share: host calls, view shells, stored data and small text tools.
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
/// Rows in one page of a long list.
pub const PAGE: usize = 100;
const FILE_LIMIT: u64 = 8 * 1024 * 1024;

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

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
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
    keys(view, id, &modifiers, key);
}

pub fn keys(view: &mut View, id: &str, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.iter_mut().find(|a| a["id"] == id) {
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

pub fn detail(markdown: &str, actions: &[String]) -> Value {
    ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
}

/// A page with a plain heading and text. Neither is read as Markdown.
pub fn page(title: &str, body: &str, actions: &[String]) -> Value {
    detail(&format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body)), actions)
}

pub fn field(kind: &str, id: &str, title: &str, mut props: Value) -> Value {
    props["id"] = json!(id);
    props["title"] = json!(title);
    ui::node(&format!("Form.{kind}"), props, vec![])
}

pub fn description(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

pub fn form(back: Option<String>, actions: &[String], fields: Vec<Value>) -> Value {
    let mut root = ui::node("Form", json!({"actionIds": actions}), fields);
    if let Some(back) = back {
        root["props"]["backActionId"] = json!(back);
    }
    root
}

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

/// How many rows of a paged list to show.
pub fn limit(state: &Value) -> usize {
    state["limit"].as_u64().map_or(PAGE, |n| n as usize)
}

pub fn contains(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(&query.trim().to_lowercase())
}

pub fn count(n: usize, one: &str) -> String {
    format!("{} {one}{}", grouped(n as u64), if n == 1 { "" } else { "s" })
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

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A stored time in milliseconds in the computer's time zone.
pub fn local_time(ms: i64, format: &str) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(time) => time.format(format).to_string(),
        None => "unknown date".into(),
    }
}

fn random() -> u64 {
    let mut bytes = [0; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return now() as u64;
    }
    u64::from_le_bytes(bytes)
}

pub fn new_id() -> String {
    format!("{:016x}{:016x}", random(), random())
}

pub fn shuffle<T>(items: &mut [T]) {
    for i in (1..items.len()).rev() {
        items.swap(i, (random() % (i as u64 + 1)) as usize);
    }
}

/// The first path of a file field.
pub fn picked(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value[0].as_str()).filter(|path| !path.trim().is_empty())
}

/// A text file with Unix line ends and without a byte order mark.
pub async fn read_text(path: &str) -> Result<String, String> {
    let path = PathBuf::from(path);
    tokio::task::spawn_blocking(move || {
        let size = std::fs::metadata(&path).map_err(|_| "That file cannot be read")?;
        if !size.is_file() || size.len() > FILE_LIMIT {
            return Err("Choose a text file of at most 8 MB".to_owned());
        }
        let bytes = std::fs::read(&path).map_err(|_| "That file cannot be read")?;
        let text = String::from_utf8(bytes).map_err(|_| "That file is not UTF-8 text")?;
        Ok(text.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
    })
    .await
    .map_err(|_| "That file cannot be read")?
}

/// Writes a new file and never replaces one: "words.txt" becomes "words-2.txt" when it is taken.
pub async fn write_new(folder: PathBuf, stem: &str, extension: &str, text: String) -> Result<PathBuf, String> {
    let (stem, extension) = (stem.to_owned(), extension.to_owned());
    tokio::task::spawn_blocking(move || {
        if !folder.is_dir() {
            return Err("That folder does not exist".to_owned());
        }
        for n in 1..1000 {
            let name = if n == 1 { format!("{stem}.{extension}") } else { format!("{stem}-{n}.{extension}") };
            let path = folder.join(name);
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    use std::io::Write;
                    if file.write_all(text.as_bytes()).is_err() {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err("The file could not be written. Is the disk full?".into());
                    }
                    return Ok(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err("Tezbar may not write to that folder".into()),
            }
        }
        Err("That folder already holds too many files with this name".into())
    })
    .await
    .map_err(|_| "The file could not be written")?
}

pub fn home() -> Result<PathBuf, String> {
    dirs::home_dir().ok_or_else(|| "Your home folder could not be found".into())
}

/// The Downloads folder. Tests name another one, so that they never write to the real folder.
pub fn downloads() -> Result<PathBuf, String> {
    #[cfg(feature = "fixture-network")]
    if let Some(folder) = std::env::var_os("TEZBAR_W15_DOWNLOADS") {
        return Ok(folder.into());
    }
    dirs::download_dir().or_else(dirs::desktop_dir).map_or_else(home, Ok)
}

/// "~" and "~/notes" start in the home folder.
pub fn expand_home(raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some("") => home(),
        Some(rest) if rest.starts_with(['/', '\\']) => Ok(home()?.join(rest.trim_start_matches(['/', '\\']))),
        _ if raw.is_empty() => Err("Enter a folder".into()),
        _ if Path::new(raw).is_absolute() => Ok(raw.into()),
        _ => Err("Enter the full path of a folder".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_counts_are_readable() {
        assert_eq!([0, 999, 1000, 1_234_567].map(grouped), ["0", "999", "1,000", "1,234,567"]);
        assert_eq!((count(1, "word"), count(1200, "word")), ("1 word".into(), "1,200 words".into()));
    }

    #[test]
    fn shuffling_keeps_every_item() {
        let mut items: Vec<_> = (0..50).collect();
        shuffle(&mut items);
        items.sort();
        assert_eq!(items, (0..50).collect::<Vec<_>>());
        shuffle::<u8>(&mut []);
    }

    #[test]
    fn folders_need_a_full_path() {
        assert_eq!(expand_home("~").unwrap(), home().unwrap());
        assert_eq!(expand_home(" ~/a b ").unwrap(), home().unwrap().join("a b"));
        assert!(expand_home("notes").is_err());
        assert!(expand_home("").is_err());
    }

    #[test]
    fn missing_arrays_are_created() {
        let mut data = json!({"a": "text"});
        array(&mut data, "a").push(json!(1));
        array(&mut data, "b").push(json!(2));
        assert_eq!(data, json!({"a": [1], "b": [2]}));
    }
}
