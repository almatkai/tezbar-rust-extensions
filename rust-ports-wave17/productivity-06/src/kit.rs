//! What the extensions of this lane share: text, screens, rows, forms and host calls. It joins the
//! helpers of the accepted lanes `productivity-01` (stable actions) and `productivity-03` (screens).
use crate::task;
use serde_json::{json, Value};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use tezbar_port_kit::ui::View;

/// The most text one command takes in.
pub const MAX_TEXT: usize = 200_000;
/// The most rows a list draws. The search looks through everything.
pub const MAX_ROWS: usize = 100;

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

/// Markdown written by a model. Remote images outside code become plain text, so that an answer
/// cannot make Tezbar load an address.
pub fn answer_markdown(text: &str) -> String {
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

/// The text between two marks of Markdown such as `**`, and what follows. The text must begin with the mark.
pub fn paired<'a>(text: &'a str, mark: &str) -> Option<(&'a str, &'a str)> {
    let rest = text.strip_prefix(mark)?;
    let mut end = rest.find(mark)?;
    // In "**a *b***" the first of the three stars closes the inner mark.
    if mark.len() == 2 && rest[end..].chars().take_while(|c| mark.starts_with(*c)).count() == 3 {
        end += 1;
    }
    let inner = &rest[..end];
    (!inner.trim().is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ')).then_some((inner, &rest[end + mark.len()..]))
}

/// The address of a server the user runs, without a slash at the end.
pub fn server(raw: &str) -> Option<String> {
    let link = web::safe_link(raw)?;
    (!link.contains(['?', '#'])).then(|| link.trim_end_matches('/').to_owned())
}

/// Text inside an address, with every special character escaped.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Text that is shown inside a page of HTML.
pub fn html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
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

    fn act(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("action", title, verb, data.into())
    }

    /// An action that sends the current form values.
    fn send(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        self.button("submit-form", title, verb, data.into())
    }

    /// An action that looks dangerous.
    fn danger(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String;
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

    fn danger(&mut self, title: &str, verb: &str, data: impl Into<Value>) -> String {
        let id = self.act(title, verb, data);
        if let Some(action) = self.actions.iter_mut().find(|a| a["id"] == id.as_str()).and_then(Value::as_object_mut) {
            action.insert("style".into(), json!("destructive"));
        }
        id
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

/// Goes back to the first screen.
pub fn home(state: &mut Value) {
    if let Some(nav) = state["nav"].as_array_mut() {
        nav.truncate(1);
    }
}

/// The number of the form on screen. The app keeps what was typed while a field has the same id,
/// so every new form has fields with new ids. The number also belongs into the data of the
/// action that saves the form: a second press finds that this form is gone, and does nothing.
pub fn form_number(state: &mut Value) -> i64 {
    if let Some(number) = top(state)["form"].as_i64() {
        return number;
    }
    let number = state["forms"].as_i64().unwrap_or(0).saturating_add(1);
    if let Some(state) = state.as_object_mut() {
        state.insert("forms".into(), json!(number));
    }
    change_top(state, &json!({"form": number}));
    number
}

/// The next drawing of this screen shows a new, empty form.
pub fn renew(state: &mut Value) {
    change_top(state, &json!({"form": null}));
}

/// The id of a field in the form on screen.
pub fn slot(state: &Value, name: &str) -> String {
    format!("{name}-{}", top(state)["form"].as_i64().unwrap_or(0))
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

/// What was picked in a menu next to the search field.
pub fn chosen(payload: &Value) -> Option<String> {
    Some(ui::bounded(payload["formValues"]["value"].as_str()?, 8000))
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

/// The reply with a notice that something is not as wished.
pub fn warn(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "failure", "title": title}]);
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

/// A field where several of the options can be picked. The order of picking is kept.
pub fn tags(id: &str, title: &str, value: &[String], options: &[(String, String)]) -> Value {
    let rows = options.iter().map(|(value, title)| ui::node("Form.TagPicker.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.TagPicker", json!({"id": id, "title": title, "defaultValue": value}), rows.collect())
}

/// What was picked in such a field.
pub fn picked(payload: &Value, id: &str) -> Vec<String> {
    list(&payload["formValues"][id]).iter().filter_map(Value::as_str).map(str::to_owned).collect()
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
    let ask = json!({"title": title, "message": title, "detail": text, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(ui::hud("Pasted"))
}

/// The text of a host reply, which is a string or an object with `text`.
fn said_by_host(reply: &Value) -> String {
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned()
}

/// The copied text; empty when there is none.
pub async fn clipboard_text(ctx: &ExtensionContext) -> Result<String, String> {
    let text = said_by_host(&ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default());
    if text.len() > MAX_TEXT {
        return Err("The text on the clipboard is too long. Copy a shorter part.".into());
    }
    Ok(text)
}

/// Opens a link that belongs to a program, or a file this extension has written.
pub async fn launch(ctx: &ExtensionContext, target: &str, failed: &str) -> CoreResult {
    ui::checked(sdk::open(ctx, target).await?, failed)?;
    Ok(sdk::unchanged())
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "The folder could not be opened")?;
    Ok(sdk::unchanged())
}

// ---- Files ----

/// The home folder. A test build gets a pretend one and never sees the real one.
fn home_folder() -> Option<PathBuf> {
    if cfg!(feature = "fixture-network") {
        return std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|home| home.is_absolute());
    }
    dirs::home_dir()
}

/// A path from the settings, where `~` and `$HOME` stand for the home folder.
pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix("$HOME").or_else(|| raw.strip_prefix('~')) {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let parts = rest.split(['/', '\\']).filter(|part| !part.is_empty());
            parts.fold(home_folder().unwrap_or_default(),|path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
}

/// Writes a new file under the first free name; never replaces a file.
pub fn create_file(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let failed = |error: std::io::Error| format!("Could not save the file: {error}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    for attempt in 1..1000 {
        let suffix = if attempt == 1 { String::new() } else { format!(" {attempt}") };
        let target = folder.join(format!("{stem}{suffix}.{extension}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut file) => return file.write_all(bytes).map(|()| target).map_err(failed),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed(error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

/// Replaces a file in one step, so that a failure never leaves half of it.
pub fn replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        // A link keeps pointing at the same file.
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let mut temp = tempfile::NamedTempFile::new_in(target.parent().unwrap_or(Path::new(".")))?;
        if let Ok(old) = std::fs::metadata(&target) {
            temp.as_file().set_permissions(old.permissions())?;
        }
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(&target)?;
        Ok(())
    };
    write().map_err(|error| format!("Could not save the file: {error}"))
}

/// Changes a list in the extension's own store.
pub async fn change_list<T: Send + 'static>(
    ctx: &ExtensionContext,
    store: &str,
    key: &'static str,
    change: impl FnOnce(&mut Vec<Value>) -> T + Send + 'static,
) -> Result<T, String> {
    let (sender, result) = std::sync::mpsc::channel();
    let saved = sdk::update_store(ctx, store, move |saved| {
        let mut rows = list(&saved[key]).to_vec();
        let _ = sender.send(change(&mut rows));
        if let Some(saved) = saved.as_object_mut() {
            saved.insert(key.into(), Value::Array(rows));
        }
        Ok(())
    });
    let failed = "Could not save the change on this computer";
    saved.await.map_err(|_| failed)?;
    result.try_recv().map_err(|_| failed.into())
}

pub async fn read_list(ctx: &ExtensionContext, store: &str, key: &str) -> Result<Vec<Value>, String> {
    Ok(list(&sdk::read_store(ctx, store).await?[key]).to_vec())
}

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_and_addresses_are_checked() {
        assert_eq!(server(" http://localhost:11434/ ").as_deref(), Some("http://localhost:11434"));
        for bad in ["", "localhost", "ftp://a.b", "http://a.b/?q=1", "http://u:p@a.b"] {
            assert_eq!(server(bad), None, "{bad}");
        }
        assert_eq!(encode("a b/я&'"), "a%20b%2F%D1%8F%26'");
        assert_eq!(html("<a b=\"&\">"), "&lt;a b=&quot;&amp;&quot;&gt;");
    }

    #[test]
    fn a_new_file_never_replaces_another() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("новая");
        assert_eq!(create_file(&folder, "a", "html", b"old").unwrap().file_name().unwrap(), "a.html");
        assert_eq!(create_file(&folder, "a", "html", b"new").unwrap().file_name().unwrap(), "a 2.html");
        assert_eq!(std::fs::read(folder.join("a.html")).unwrap(), b"old");
        let file = folder.join("a.html");
        replace_file(&file, b"changed").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"changed");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    }

    #[test]
    fn ids_survive_a_new_drawing_and_differ_by_title() {
        let draw = || {
            let mut view = View::default();
            let first = view.act("Stop", "stop", 7);
            view.act("Stop", "stop", 7);
            view.act("Halt", "stop", 7);
            view.danger("Delete", "delete", 1);
            assert_eq!((view.actions.len(), &view.actions[2]["style"]), (3, &json!("destructive")));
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
        assert_eq!((paired("**a *b*** c", "**"), paired("**a** *b*", "**")), (Some(("a *b*", " c")), Some(("a", " *b*"))));
        assert_eq!((paired("****", "**"), paired("* a *", "*"), paired("`", "`")), (None, None, None));
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
        assert_eq!((count(1, "link"), count(0, "link")), ("1 link".into(), "0 links".into()));
        assert_eq!((local_time(i64::MAX), local_time(0).len()), (String::new(), 16));
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let shown = answer_markdown("![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1];\n```\n![z](u)");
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
        home(&mut Value::Null);
    }

    #[test]
    fn every_new_form_has_its_own_number() {
        let mut state = json!({"nav": [{"screen": "a"}]});
        assert_eq!((form_number(&mut state), form_number(&mut state), slot(&state, "title")), (1, 1, "title-1".into()));
        renew(&mut state);
        assert_eq!(form_number(&mut state), 2);
        push(&mut state, json!({"screen": "b"}));
        assert_eq!((form_number(&mut state), slot(&state, "title")), (3, "title-3".into()));
        home(&mut state);
        assert_eq!(slot(&state, "title"), "title-2");
    }
}
