//! What the extensions of this lane share: a stack of screens, notices, rows and form fields.
//!
//! A screen is a JSON object in the session state. `App::load` fetches into it and `App::draw`
//! turns it into a view without any requests, so going back or drawing again costs nothing.
use serde_json::{json, Value};
use std::{future::Future, path::Path};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// The folder of the original extensions at the commit these ports were made from. Collections of
/// texts stay there and are read when they are needed.
pub const UPSTREAM: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions";

/// A problem the user can act on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The settings can solve it.
    pub setup: bool,
    /// A page that helps: its title and address.
    pub page: Option<(&'static str, String)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        let setup = message.contains("settings");
        Self { setup, ..Self::titled("Something Went Wrong", message) }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        format!("{}: {}", fault.title, fault.message)
    }
}

impl Fault {
    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), ..Self::default() }
    }

    /// Something has to be entered in the settings.
    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { setup: true, ..Self::titled(title, message) }
    }

    pub fn page(mut self, title: &'static str, url: &str) -> Self {
        self.page = Some((title, url.to_owned()));
        self
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    /// Fetch again.
    Reload,
    /// Draw again with a success message.
    Said(String, String),
    /// Fetch again and show a success message.
    Changed(String, String),
    Push(Value),
}

pub trait App: Sync {
    fn home(&self) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send;
}

/// Sets a field of a JSON object; anything else stays as it is.
pub fn set(target: &mut Value, name: &str, value: impl Into<Value>) {
    if let Some(fields) = target.as_object_mut() {
        fields.insert(name.to_owned(), value.into());
    }
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).filter(|s| s.is_object()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    let fault = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => json!({"title": fault.title, "message": fault.message, "setup": fault.setup, "page": fault.page}),
    };
    set(&mut screen, "fault", fault);
    put(state, screen);
}

fn trouble(fault: &Value, view: &mut View) -> (String, Value) {
    let mut ids = vec![];
    if fault["setup"] == true {
        ids.push(view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(title), Some(url)) = (fault["page"][0].as_str(), fault["page"][1].as_str()) {
        ids.push(view.action(title, "open", url));
    }
    ids.push(refresh(view));
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
    (title.to_owned(), detail(&markdown, vec![], ids))
}

fn draw(app: &impl App, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let (title, mut root) = if screen["fault"].is_object() { trouble(&screen["fault"], &mut view) } else { app.draw(&screen, &mut view) };
    if depth > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &title, root)
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

pub async fn open_settings(ctx: &ExtensionContext) -> Result<(), String> {
    ui::checked(ctx.host("host.settings.open", json!({"section": "extensions"})).await?, "Tezbar could not open the settings")?;
    Ok(())
}

/// Shows a file or folder in Finder or File Explorer.
async fn reveal(ctx: &ExtensionContext, path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err("This file or folder does not exist".into());
    }
    ui::checked(ctx.host("host.shell.reveal", json!({"path": path})).await?, "Tezbar could not show the file")?;
    Ok(())
}

/// Opens a file with the program that belongs to it.
async fn open_file(ctx: &ExtensionContext, path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err("The file is no longer there".into());
    }
    ui::checked(sdk::open(ctx, path).await?, "Tezbar could not open the file")?;
    Ok(())
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let raw = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, raw).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "settings" => open_settings(ctx).await.map(|()| sdk::unchanged()),
        "reveal" => reveal(ctx, raw).await.map(|()| sdk::unchanged()),
        "open-file" => open_file(ctx, raw).await.map(|()| sdk::unchanged()),
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"stack": [app.home()]});
            load(app, ctx, state).await;
            Ok(draw(app, state))
        }
        "extension:search-text-changed" => {
            // Only a list that asked for it: the app filters the other ones itself.
            let mut screen = top(state);
            if !screen["query"].is_string() {
                return Ok(sdk::unchanged());
            }
            set(&mut screen, "query", ui::clean_line(text(payload, "searchText"), 400));
            put(state, screen);
            Ok(draw(app, state))
        }
        "extension:invoke-action" => invoke(app, ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    if let Some(done) = common(ctx, &verb, &data).await {
        return done;
    }
    let after = match verb.as_str() {
        "back" => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            Ok(After::Redraw)
        }
        "refresh" => Ok(After::Reload),
        "push" => Ok(After::Push(data)),
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, &verb, data, payload, &mut screen).await;
            put(state, screen);
            result
        }
    };
    Ok(match after {
        Err(fault) => with_toast(draw(app, state), &fault.title, &fault.message, false),
        Ok(After::Stay) => sdk::unchanged(),
        Ok(After::Redraw) => draw(app, state),
        Ok(After::Said(title, message)) => with_toast(draw(app, state), &title, &message, true),
        Ok(After::Reload) => {
            load(app, ctx, state).await;
            draw(app, state)
        }
        Ok(After::Changed(title, message)) => {
            load(app, ctx, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
        Ok(After::Push(screen)) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            draw(app, state)
        }
    })
}

/// Asks before something that cannot be undone.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": message, "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning"});
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

/// Changes a store. Nothing is written when `work` fails.
pub async fn change(ctx: &ExtensionContext, store: &str, work: impl FnOnce(&mut Value) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, store, work).await.map(|_| ())
}

/// Text from the clipboard or the selection; having none is not an error.
pub async fn given_text(ctx: &ExtensionContext, method: &str) -> String {
    let request = if method == "host.clipboard.read" { json!({"format": "text"}) } else { json!({"kind": "text"}) };
    let reply = ctx.host(method, request).await.unwrap_or_default();
    reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().trim().to_owned()
}

// ---- Values from outside ----

/// Characters that turn the direction of the text around them or are not seen at all.
fn hidden(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Text of several lines without control and direction characters.
pub fn plain(raw: &str, max_bytes: usize) -> String {
    ui::bounded(raw, max_bytes).replace(hidden, "")
}

/// The same as one line.
pub fn line(raw: &str) -> String {
    ui::clean_line(raw, 600).replace(hidden, "")
}

/// Text from outside, for a markdown page.
pub fn quoted(raw: &str) -> String {
    ui::escape_markdown(&plain(raw, 20_000))
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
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

/// The address of a picture the app can load; empty when there is none.
pub fn picture(value: &Value) -> String {
    let link = web::safe_link(value.as_str().unwrap_or_default()).filter(|link| link.starts_with("https://"));
    link.map(|link| link.replace('(', "%28").replace(')', "%29")).unwrap_or_default()
}

pub fn preference(payload: &Value, name: &str) -> String {
    text(&payload["preferences"], name).trim().to_owned()
}

/// A number below `limit` that nobody can foresee.
pub fn random(limit: usize) -> usize {
    let mut raw = [0; 8];
    // Without a source of chance the first entry is as good as any.
    let _ = getrandom::fill(&mut raw);
    usize::try_from(u64::from_le_bytes(raw) % (limit.max(1) as u64)).unwrap_or(0)
}

/// 32 characters for a name nobody else uses.
pub fn unique() -> String {
    (0..32).map(|_| char::from_digit(random(16) as u32, 16).unwrap_or('0')).collect()
}

// ---- Rows ----

/// A list row. Outside text is cut to one line.
pub fn row(id: &str, title: &str, subtitle: &str, icon: impl Into<Value>, notes: &[&str], actions: Vec<String>) -> Value {
    let title = line(title);
    let mut item = ui::list_item(id, if title.is_empty() { "Untitled" } else { &title }, &line(subtitle), None, actions);
    item["props"]["icon"] = icon.into();
    item["props"]["accessories"] = notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": line(n)})).collect();
    item
}

pub fn tinted(icon: &str, color: &str) -> Value {
    json!({"source": icon, "tintColor": color})
}

/// What the panel beside a list row is called in the names of its nodes.
pub const ASIDE: &str = "List.Item.Detail";

/// A row of a metadata panel; nothing when the value is empty. `kind` is "Detail" or `ASIDE`.
pub fn label(kind: &str, title: &str, value: &str) -> Option<Value> {
    let value = line(value);
    (!value.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": value}), vec![]))
}

pub fn link(kind: &str, title: &str, shown: &str, url: &str) -> Option<Value> {
    let target = web::safe_link(url)?;
    Some(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": line(shown), "target": target}), vec![]))
}

/// The panel beside a row, for a list with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: Vec<Option<Value>>) {
    let mut panel = ui::node(ASIDE, json!({"markdown": markdown}), vec![]);
    let rows: Vec<Value> = rows.into_iter().flatten().collect();
    if !rows.is_empty() {
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    }
    item["children"] = json!([panel]);
}

/// A page of markdown with a metadata panel.
pub fn detail(markdown: &str, rows: Vec<Option<Value>>, actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    let rows: Vec<Value> = rows.into_iter().flatten().collect();
    if !rows.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    }
    root
}

pub fn section(title: &str, subtitle: &str, rows: Vec<Value>) -> Value {
    ui::node("List.Section", json!({"title": title, "subtitle": subtitle}), rows)
}

/// The shortcut of the action added last.
pub fn key(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    key(view, &["cmd"], "r");
    id
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// What the app calls the program that shows files.
pub const FILES: &str = if cfg!(windows) { "File Explorer" } else { "Finder" };

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_from_outside_become_text() {
        assert_eq!([count(1, "file"), count(0, "file")], ["1 file", "0 files"]);
        assert_eq!((clip("Привет, мир", 6), clip("🎬", 3)), ("Привет…".into(), "🎬".into()));
        assert_eq!(line("exe\u{202e}gpj.a\nb\u{1b}[31m"), "exegpj.a b[31m");
        assert_eq!(picture(&json!("https://a.b/c(1).jpg")), "https://a.b/c%281%29.jpg");
        assert_eq!((picture(&json!("http://a.b/c.jpg")), picture(&json!(7))), (String::new(), String::new()));
        assert_eq!(plain("a\u{0}б\n", 3), "aб");
    }

    #[test]
    fn chance_stays_in_its_limits() {
        assert!((0..200).all(|_| random(3) < 3));
        assert_eq!((random(0), random(1)), (0, 0));
        assert_eq!(unique().len(), 32);
        assert_ne!(unique(), unique());
    }

    #[test]
    fn a_message_about_the_settings_offers_them() {
        assert!(Fault::from("Check the key in the settings").setup);
        assert!(!Fault::from("No connection").setup);
    }
}
