//! What the extensions of this lane share: text, screens, rows, forms and host calls. After the
//! accepted lane `productivity-05`, with the handling of damaged files of `productivity-12`.
use crate::task;
use serde_json::{json, Value};
use std::hash::{DefaultHasher, Hash, Hasher};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub use tezbar_port_kit::ui::View;

/// The most text one command takes in.
pub const MAX_TEXT: usize = 200_000;
/// The most rows a list draws. The search looks through everything.
pub const MAX_ROWS: usize = 100;
/// The list inside every store of this lane.
pub const LIST: &str = "items";

/// How many characters each of several rows can show beside it. The app takes views of up to 2 MB.
pub fn room(rows: usize) -> usize {
    400_000 / rows.clamp(1, MAX_ROWS)
}

// ---- Text ----

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Marks that hide text or reorder it.
fn hides(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// One clean line, for titles and labels.
pub fn line(text: &str) -> String {
    let kept: String = text.chars().take(1200).filter(|c| !hides(*c)).collect();
    ui::clean_line(&kept, 300)
}

pub fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// "1 item", "2 items"
pub fn count(number: usize, one: &str) -> String {
    format!("{number} {one}{}", if number == 1 { "" } else { "s" })
}

/// Whether every typed word occurs in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let all = texts.join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

/// Text that Markdown must show as it is, with its line breaks.
pub fn plain(text: &str) -> String {
    let lines = text.lines().map(|line| {
        let body = line.trim_start();
        // A row of "=" under a line would turn that line into a heading.
        let guard = if body.starts_with('=') { "\\" } else { "" };
        format!("{guard}{}{}", ui::escape_markdown(body), if body.is_empty() { "" } else { "  " })
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// A code block, whatever backticks it contains.
pub fn code_block(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", text.trim_end())
}

/// Markdown of somebody else. Remote images outside code become plain text, so that a text cannot
/// make Tezbar load an address.
pub fn foreign_markdown(text: &str) -> String {
    let (mut out, mut fence) = (String::with_capacity(text.len()), None::<String>);
    for line in text.split_inclusive('\n') {
        let bare = line.trim_start();
        let mark = bare.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run: String = bare.chars().take_while(|c| Some(*c) == mark).collect();
        if let Some(open) = &fence {
            if run.starts_with(open.as_str()) && bare[run.len()..].trim().is_empty() {
                fence = None;
            }
            out.push_str(line);
        } else if run.len() >= 3 {
            fence = Some(run);
            out.push_str(line);
        } else {
            for (i, piece) in line.split('`').enumerate() {
                if i > 0 {
                    out.push('`');
                }
                if i % 2 == 0 {
                    out.push_str(&piece.replace("![", "!\\[").replace("<img", "&lt;img").replace("<IMG", "&lt;IMG"));
                } else {
                    out.push_str(piece);
                }
            }
        }
    }
    out
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Local time from milliseconds since 1970.
pub fn local_time(millis: i64) -> String {
    let time = chrono::DateTime::from_timestamp_millis(millis);
    time.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

pub fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| "The system's random source is not available")?;
    Ok(format!("{:016x}", u64::from_le_bytes(bytes)))
}

// ---- Settings ----

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

pub fn checked(payload: &Value, name: &str) -> bool {
    payload["preferences"][name] == true
}

/// A key that goes into a request header, or why it cannot be used.
pub fn key(payload: &Value, name: &str, label: &str) -> Result<String, String> {
    let value = preference(payload, name);
    if value.is_empty() {
        return Err(format!("Add your {label} in the extension settings"));
    }
    if value.len() > 4096 || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!("The {label} in the extension settings contains characters it cannot have"));
    }
    Ok(value)
}

// ---- Actions ----

/// Action ids that stay the same when a screen is drawn again, so that a click on "Stop" still
/// finds its target while an answer arrives.
fn stable(title: &str, verb: &str, data: &Value) -> String {
    let mut hasher = DefaultHasher::new();
    (title, verb, data.to_string()).hash(&mut hasher);
    format!("{verb}-{:016x}", hasher.finish())
}

pub trait Panel {
    /// An id for a callback that is not listed as an action.
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String;
    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String;
    fn change(&mut self, id: &str, name: &str, value: Value);

    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("action", title, verb, data.into())
    }

    /// An action that sends the current form values.
    fn send(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("submit-form", title, verb, data.into())
    }

    /// An action that looks dangerous.
    fn danger(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        let id = self.act(title, verb, data);
        self.change(&id, "style", json!("destructive"));
        id
    }

    /// Gives an action a shortcut.
    fn keyed(&mut self, id: String, modifiers: &[&str], key: &str) -> String {
        self.change(&id, "shortcut", json!({"modifiers": modifiers, "key": key}));
        id
    }
}

impl Panel for View {
    fn hook(&mut self, verb: &str, data: impl Into<Value>) -> String {
        let data = data.into();
        let id = stable("", verb, &data);
        self.routes.insert(id.clone(), json!({"verb": verb, "data": data}));
        id
    }

    fn button(&mut self, kind: &str, title: &str, verb: &str, data: Value) -> String {
        let id = stable(title, verb, &data);
        let route = json!({"verb": verb, "data": data});
        if self.routes.insert(id.clone(), route).is_none() {
            self.actions.push(json!({"kind": kind, "id": id, "title": title}));
        }
        id
    }

    fn change(&mut self, id: &str, name: &str, value: Value) {
        if let Some(action) = self.actions.iter_mut().find(|a| a["id"] == id).and_then(Value::as_object_mut) {
            action.insert(name.into(), value);
        }
    }
}

// ---- Screens ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. A screen with a
// `q` key takes the search text. A screen with `"live": true` is drawn again when a background
// task asks for it; the others are left alone, so that a form being filled in is not disturbed.

pub enum Step {
    Show,
    Verb(String, Value),
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

pub fn query(state: &Value) -> String {
    ui::text(&top(state), "q").to_owned()
}

pub fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut()).and_then(Value::as_object_mut);
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        screen.extend(change.clone());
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
    match op {
        "extension:dispose-session" => {
            task::forget(payload);
            return Ok(Step::Done(sdk::unchanged()));
        }
        "extension:refresh-session" if top(state)["live"] != true => return Ok(Step::Done(sdk::unchanged())),
        "extension:run-command" => {
            task::forget(payload);
            *state = json!({"nav": [root]});
            return Ok(Step::Show);
        }
        _ if !state["nav"].is_array() => {
            *state = json!({"nav": [root]});
            return Ok(Step::Show);
        }
        "extension:refresh-session" => return Ok(Step::Show),
        "extension:search-text-changed" => {
            if !top(state)["q"].is_string() {
                return Ok(Step::Done(sdk::unchanged()));
            }
            change_top(state, &json!({"q": ui::bounded(ui::text(payload, "searchText"), 20_000)}));
            return Ok(Step::Show);
        }
        "extension:invoke-action" => {}
        _ => return Ok(Step::Done(sdk::unchanged())),
    }
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(Step::Show) };
    match verb.as_str() {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
        "settings" => settings(ctx).await.map(Step::Done),
        "repair" => Ok(if repair(ctx, data.as_str().unwrap_or_default()).await? { Step::Show } else { Step::Done(sdk::unchanged()) }),
        "back" => {
            pop(state);
            Ok(Step::Show)
        }
        "push" => {
            push(state, data);
            Ok(Step::Show)
        }
        _ => Ok(Step::Verb(verb, data)),
    }
}

/// What was picked in a menu next to the search field, or typed into a field that reports changes.
pub fn chosen(payload: &Value) -> Option<String> {
    Some(ui::bounded(payload["formValues"]["value"].as_str()?, MAX_TEXT))
}

/// A menu next to the search field. Its choice arrives as `verb`; see `chosen`.
pub fn menu(view: &mut View, tooltip: &str, selected: &str, verb: &str, options: &[(&str, &str)]) -> Value {
    let action = view.hook(verb, Value::Null);
    let rows = options.iter().map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": action}), rows.collect())
}

/// Completes a screen: Back, and how it reacts to typing.
pub fn finish(state: &mut Value, mut view: View, title: &str, mut root: Value) -> Value {
    let (deep, screen) = (list(&state["nav"]).len() > 1, top(state));
    if (root["type"] == "List" || root["type"] == "Grid") && (screen["q"].is_string() || deep) {
        // Left alone the app would hide the rows that do not contain the search text.
        root["props"]["filtering"] = json!(false);
        root["props"]["__hasServerSearch"] = json!(true);
        root["props"]["searchText"] = json!(ui::text(&screen, "q"));
    }
    if deep {
        root["props"]["backActionId"] = json!(view.hook("back", Value::Null));
    }
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A list with one message instead of rows.
pub fn notice(state: &mut Value, view: View, title: &str, text: &str, actions: &[String]) -> Value {
    let root = ui::node("List", json!({"actionIds": actions}), vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root)
}

/// A page with a message, for example a failure with a way out.
pub fn message(state: &mut Value, view: View, title: &str, text: &str, actions: &[String]) -> Value {
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), plain(text));
    finish(state, view, title, detail(&markdown, vec![], actions))
}

/// The page for a setting that is missing or wrong.
pub fn needs_settings(state: &mut Value, reason: &str, text: &str) -> Value {
    let mut view = View::default();
    let actions = [view.act("Open Settings", "settings", Value::Null), view.act("Try Again", "again", Value::Null)];
    message(state, view, reason, text, &actions)
}

/// The reply with a notice on top.
pub fn say(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title}]);
    reply
}

// ---- Rows ----

pub fn row(key: &str, title: &str, subtitle: &str, icon: &str, accessories: &[&str], actions: &[String]) -> Value {
    let shown: Vec<Value> = accessories.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    let mut props = json!({"id": key, "title": title, "subtitle": subtitle, "accessories": shown, "actionIds": actions});
    if !icon.is_empty() {
        props["icon"] = json!(icon);
    }
    ui::node("List.Item", props, vec![])
}

/// Label rows for a metadata panel; empty values are left out. `kind` is "Detail" or `ASIDE`.
pub fn labels(kind: &str, pairs: &[(&str, String)]) -> Vec<Value> {
    let shown = pairs.iter().filter(|(_, text)| !text.is_empty());
    shown.map(|(title, text)| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])).collect()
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

pub fn checkbox(id: &str, title: &str, label: &str, value: bool) -> Value {
    ui::node("Form.Checkbox", json!({"id": id, "title": title, "label": label, "defaultValue": value}), vec![])
}

pub fn choice(id: &str, title: &str, value: &str, options: &[(&str, &str)]) -> Value {
    let rows = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), rows.collect())
}

pub fn remark(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

pub fn form(actions: &[String], fields: Vec<Value>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), fields)
}

/// What was entered in a field, trimmed.
pub fn entered(payload: &Value, id: &str) -> String {
    ui::bounded(ui::text(&payload["formValues"], id), MAX_TEXT).trim().to_owned()
}

/// What was entered in a field with one line.
pub fn entered_line(payload: &Value, id: &str) -> String {
    ui::clean_line(ui::text(&payload["formValues"], id), 1000)
}

// ---- Host calls and the store ----

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open its settings")?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, text: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": title, "detail": text, "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply["response"] == 1 && reply["status"] != "cancelled")
}

/// The text of a host reply, which is a string or an object with `text`.
fn said_by_host(reply: &Value) -> String {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

/// The selected text, or `None` when nothing is selected.
pub async fn selection(ctx: &ExtensionContext) -> Option<String> {
    let text = said_by_host(&ctx.host("host.selection.read", json!({"kind": "text"})).await.ok()?);
    (!text.trim().is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

/// The text in the clipboard, or `None` when there is none.
pub async fn clipboard(ctx: &ExtensionContext) -> Option<String> {
    let text = said_by_host(&ctx.host("host.clipboard.read", json!({})).await.ok()?);
    (!text.trim().is_empty() && text.len() <= MAX_TEXT).then_some(text)
}

const DAMAGED: &str = "The file with your saved entries is damaged. It was left as it is.";

/// The list of a store. A damaged file is an error and never an empty list.
pub async fn read_list(ctx: &ExtensionContext, store: &str) -> Result<Vec<Value>, String> {
    let saved = sdk::read_store(ctx, store).await.map_err(|_| DAMAGED)?;
    match &saved[LIST] {
        Value::Null => Ok(vec![]),
        Value::Array(rows) => Ok(rows.clone()),
        _ => Err(DAMAGED.into()),
    }
}

/// Changes the list of a store. Nothing is written when the work fails or the file is damaged.
pub async fn change_list<T: Send + 'static>(
    ctx: &ExtensionContext,
    store: &str,
    change: impl FnOnce(&mut Vec<Value>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    // Reading first tells a damaged file from other trouble.
    read_list(ctx, store).await?;
    let (sender, result) = std::sync::mpsc::sync_channel(1);
    let saved = sdk::update_store(ctx, store, move |saved| {
        let mut rows = list(&saved[LIST]).to_vec();
        let outcome = change(&mut rows);
        let good = outcome.is_ok();
        let _ = sender.send(outcome);
        if !good {
            return Err("unchanged".into());
        }
        if !saved.is_object() {
            *saved = json!({});
        }
        saved[LIST] = Value::Array(rows);
        Ok(())
    });
    let saved = saved.await;
    let outcome = result.try_recv().map_err(|_| "Could not save the change on this computer")??;
    saved.map_err(|_| "Could not save the change on this computer")?;
    Ok(outcome)
}

/// The page for a damaged store, with a way out. `None` when all of them can be read.
pub async fn damaged(ctx: &ExtensionContext, state: &mut Value, stores: &[&str]) -> Option<Value> {
    for store in stores {
        if read_list(ctx, store).await.is_err() {
            let mut view = View::default();
            let actions = [view.act("Try Again", "again", Value::Null), view.danger("Put the File Aside and Start Over", "repair", *store)];
            let text = "The file with your saved entries is damaged and was left as it is. You can put it aside under another name and start with an empty list.";
            return Some(message(state, view, "Saved Entries Cannot Be Read", text, &actions));
        }
    }
    None
}

/// Renames the damaged file of a store, after a question.
async fn repair(ctx: &ExtensionContext, store: &str) -> Result<bool, String> {
    if !confirm(ctx, "Put the damaged file aside?", "Your entries stay in the renamed file, but no longer appear here.", "Put Aside").await? {
        return Ok(false);
    }
    let folder = ctx.paths.data_dir.join(store);
    let copy = folder.join(format!("damaged-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S%3f")));
    if copy.exists() {
        return Err("Wait a second and try again".into());
    }
    std::fs::rename(folder.join("storage.json"), copy).map_err(|_| "The file could not be renamed. Another program may be using it.")?;
    Ok(true)
}

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

/// Tests write into their own folder.
#[cfg(feature = "fixture-network")]
pub fn downloads() -> Option<std::path::PathBuf> {
    std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS").map(std::path::PathBuf::from)
}

#[cfg(not(feature = "fixture-network"))]
pub fn downloads() -> Option<std::path::PathBuf> {
    dirs::download_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_survive_a_new_drawing_and_differ_by_title() {
        let draw = || {
            let mut view = View::default();
            let first = view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 7);
            view.act("Halt", "stop", 7);
            let last = view.danger("Delete", "delete", 1);
            view.keyed(last, &["ctrl"], "x");
            assert_eq!((view.actions.len(), &view.actions[2]["style"], &view.actions[2]["shortcut"]["key"]), (3, &json!("destructive"), &json!("x")));
            first
        };
        assert_eq!(draw(), draw());
        assert_ne!(new_id(), new_id());
    }

    #[test]
    fn text_is_cut_and_shown_safely() {
        assert_eq!((clip("Привет, мир", 6), clip("👋👋", 5)), ("Привет…".into(), "👋👋".into()));
        assert_eq!(line("a\u{202e}b\nc"), "ab c");
        assert_eq!(plain("a*b\n\n==="), "a\\*b  \n\n\\===  ");
        assert!(code_block("a ```` b").starts_with("`````\n"));
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
        assert_eq!((count(1, "link"), count(0, "link")), ("1 link".into(), "0 links".into()));
        assert_eq!((local_time(i64::MAX), local_time(0).len()), (String::new(), 16));
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let shown = foreign_markdown("![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1];\n```\n![z](u)");
        assert!(shown.starts_with("!\\[x]") && shown.ends_with("!\\[z](u)"), "{shown}");
        assert!(shown.contains("`![y]`") && shown.contains("vec![1];"), "{shown}");
    }

    #[test]
    fn keys_must_fit_into_a_header() {
        let of = |text: &str| key(&json!({"preferences": {"k": text}}), "k", "key");
        assert_eq!(of(" abc-1 "), Ok("abc-1".into()));
        assert!(of("").unwrap_err().contains("Add your key") && of("ключ").unwrap_err().contains("characters") && of("a b").is_err());
    }

    #[test]
    fn screens_are_a_stack() {
        let mut state = json!({"nav": [{"screen": "a", "q": "x"}]});
        push(&mut state, json!({"screen": "b"}));
        assert_eq!((top(&state), query(&state)), (json!({"screen": "b"}), String::new()));
        pop(&mut state);
        pop(&mut state);
        change_top(&mut state, &json!({"q": "y"}));
        assert_eq!(state, json!({"nav": [{"screen": "a", "q": "y"}]}));
        pop(&mut Value::Null);
        change_top(&mut Value::Null, &json!({"q": 1}));
    }
}
