//! What the extensions of this lane share: a stack of screens, forms, questions and rows.
//!
//! A screen is a JSON object in the session state, which lives only in the memory of this process.
//! `App::load` fetches into it and `App::draw` turns it into a view without any I/O. Keys of a screen
//! that this file reads: `list` (typing filters its rows), `query`, `shown`, `live` (loaded again at
//! the interval of the command) and `fault`.
use serde_json::{json, Value};
use std::future::Future;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// Rows drawn at once; scrolling to the end adds as many again.
pub const ROWS: usize = 100;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
}

impl Fault {
    pub fn new(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), settings: false }
    }

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::new(title, message) }
    }
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self::new("Something Went Wrong", message)
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw and say this.
    Said(String),
    /// Fetch again and say this.
    Changed(String),
    Push(Value),
    /// Show this screen in place of the current one.
    Next(Value),
    /// Leave this screen, fetch the one below again and say this.
    Done(String),
}

pub struct Page {
    pub title: String,
    pub root: Value,
    /// More rows fit the query than were drawn.
    pub more: bool,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root, more: false }
    }
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> Page;
    fn act(&self, ctx: &ExtensionContext, call: Call<'_>, screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send;
}

/// A chosen action.
pub struct Call<'a> {
    pub verb: &'a str,
    pub data: Value,
    pub payload: &'a Value,
}

fn top(state: &Value) -> Value {
    array(&state["stack"]).last().filter(|s| s.is_object()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    let mut screen = top(state);
    screen["fault"] = match app.load(ctx, payload, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => json!({"title": fault.title, "message": fault.message, "settings": fault.settings}),
    };
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["list"] == true {
        ui::node("List", json!({}), vec![ui::empty("List.EmptyView", title, message, &ids)])
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let mut view = View::default();
    let mut page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if let Some(props) = page.root["props"].as_object_mut() {
        if screen["list"] == true {
            // The app keeps the typed text when another screen opens; its own filter would hide the new rows.
            props.insert("__hasServerSearch".into(), json!(true));
            props.insert("filtering".into(), json!(false));
            props.insert("searchText".into(), json!(text(&screen, "query")));
            props.insert("pagination".into(), json!({"hasMore": page.more}));
        }
        if array(&state["stack"]).len() > 1 {
            props.insert("backActionId".into(), json!(view.callback("back", Value::Null)));
        }
    }
    view.finish(state, &page.title, page.root)
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": if success { "success" } else { "failure" }, "title": title, "message": message}]);
    reply
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"stack": [app.home(payload)]});
            load(app, ctx, payload, state).await;
        }
        "extension:refresh-session" => {
            let before = top(state);
            if before["live"] != true {
                return Ok(sdk::unchanged());
            }
            load(app, ctx, payload, state).await;
            // One missed update is no reason to take the screen away; the next one follows.
            if top(state)["fault"].is_object() && !before["fault"].is_object() {
                put(state, before);
                return Ok(sdk::unchanged());
            }
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["list"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(clean(text(payload, "searchText"), 300));
            screen["shown"] = json!(ROWS);
            put(state, screen);
        }
        "extension:load-more" => {
            let mut screen = top(state);
            screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
            put(state, screen);
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(draw(app, state)) };
    let after = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, text(&data, "text"), text(&data, "said")).await,
        "settings" => {
            ui::checked(ctx.host("host.settings.open", json!({"section": "extensions"})).await?, "Tezbar could not open the settings")?;
            return Ok(sdk::unchanged());
        }
        "back" => {
            pop(state);
            // Something below was changed from the screen above it.
            if state["stale"].take() == true { After::Reload } else { After::Redraw }
        }
        "refresh" => After::Reload,
        "push" => After::Push(data),
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, Call { verb: &verb, data, payload }, &mut screen).await;
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false)),
            }
        }
    };
    let said = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => None,
        After::Said(said) => Some(said),
        After::Reload => {
            load(app, ctx, payload, state).await;
            None
        }
        After::Changed(said) => {
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            Some(said)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() < 32) {
                stack.push(screen);
            }
            load(app, ctx, payload, state).await;
            None
        }
        After::Next(screen) => {
            put(state, screen);
            load(app, ctx, payload, state).await;
            None
        }
        After::Done(said) => {
            pop(state);
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            Some(said)
        }
    };
    let reply = draw(app, state);
    Ok(match said {
        Some(said) => with_toast(reply, &said, "", true),
        None => reply,
    })
}

/// Asks before something that cannot be undone or that others will notice.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": clean(title, 200), "message": ui::bounded(message, 3000),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

/// Keeps one setting that carries over to the next time.
pub async fn remember(ctx: &ExtensionContext, store: &str, name: &'static str, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, store, move |saved| {
        match saved.as_object_mut() {
            Some(saved) => drop(saved.insert(name.into(), value)),
            None => *saved = json!({name: value}),
        }
        Ok(())
    })
    .await
    .map(drop)
}

// ---- Values from outside ----

/// Marks that hide text or reorder it.
fn hides(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// One line without control characters.
pub fn clean(raw: &str, max_bytes: usize) -> String {
    let kept: String = raw.chars().take(max_bytes.saturating_mul(2)).filter(|c| !hides(*c)).collect();
    ui::clean_line(&kept, max_bytes)
}

/// A piece of text or a number as one clean line; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => clean(text, 1000),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn preference(payload: &Value, name: &str) -> String {
    text(&payload["preferences"], name).trim().to_owned()
}

/// What was typed into a field, without the spaces around it.
pub fn given<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

/// Whether every typed word occurs in the text.
pub fn matches(query: &str, hay: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS)
}

/// The rows that fit what was typed, as many as the user has scrolled to, and whether some are left.
pub fn window<'a>(screen: &Value, all: impl Iterator<Item = &'a Value>, words: impl Fn(&Value) -> String) -> (Vec<&'a Value>, bool) {
    let query = text(screen, "query");
    let mut found = all.filter(|row| query.is_empty() || matches(query, &words(row)));
    let rows: Vec<&Value> = found.by_ref().take(shown(screen)).collect();
    let hidden = found.next().is_some();
    (rows, hidden)
}

// ---- Parts of views ----

/// `kind` is "List" or "Grid". The text of a screen without rows: nothing exists, or nothing fits.
pub fn nothing(kind: &str, screen: &Value, title: &str, message: &str, ids: &[String]) -> Value {
    let query = text(screen, "query");
    let kind = format!("{kind}.EmptyView");
    if query.is_empty() {
        return ui::empty(&kind, title, message, ids);
    }
    ui::empty(&kind, "No Results", &format!("Nothing here matches “{}”.", clean(query, 100)), ids)
}

pub fn row(id: &str, title: &str, subtitle: &str, icon: &str, accessories: &[String], actions: &[String]) -> Value {
    let title = clean(title, 300);
    let notes: Vec<Value> = accessories.iter().filter(|note| !note.is_empty()).map(|note| json!({"text": clean(note, 200)})).collect();
    let mut props = json!({
        "id": id, "title": if title.is_empty() { "Untitled" } else { &title }, "subtitle": clean(subtitle, 500),
        "accessories": notes, "actionIds": actions,
    });
    if !icon.is_empty() {
        props["icon"] = json!({"source": icon});
    }
    ui::node("List.Item", props, vec![])
}

/// The panel beside a row, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: &[(String, String)]) {
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !facts.is_empty() {
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), labels("List.Item.Detail.Metadata", facts));
    }
    item["children"] = json!([panel]);
}

fn labels(prefix: &str, facts: &[(String, String)]) -> Vec<Value> {
    let kind = format!("{prefix}.Label");
    facts.iter().map(|(title, value)| ui::node(&kind, json!({"title": clean(title, 100), "text": clean(value, 1000)}), vec![])).collect()
}

pub fn detail(markdown: &str, facts: &[(String, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if !facts.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), labels("Detail.Metadata", facts));
    }
    root
}

/// A form field. A value typed before a failed attempt comes back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: Value, placeholder: &str) -> Value {
    let typed = &screen["values"][id];
    let value = if typed.is_null() { default } else { typed.clone() };
    ui::node(&format!("Form.{kind}"), json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

/// Gives the last added action the key with Cmd.
pub fn key(view: &mut View, key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": ["cmd"], "key": key});
    }
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// Adds an "open in the browser" action when the address is safe to open.
pub fn link(view: &mut View, ids: &mut Vec<String>, title: &str, url: &str) {
    if let Some(url) = web::safe_link(url) {
        ids.push(view.action(title, "open", url));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_outside_is_one_clean_line() {
        assert_eq!(clean("a\u{202e}b\n\u{1b}[31mc\u{0}", 100), "ab [31mc");
        assert!(clean(&"Кайрат ⚽ ".repeat(500), 300).len() <= 300);
        assert_eq!([show(&json!(3)), show(&json!(null)), show(&json!(["x"]))], ["3", "", ""]);
    }

    #[test]
    fn a_window_filters_first_and_then_cuts() {
        let rows = [json!("Мир 1"), json!("нет"), json!("мир 2"), json!("МИР 3")];
        let of = |screen: Value| {
            let (rows, more) = window(&screen, rows.iter(), show);
            (rows.len(), more)
        };
        assert_eq!(of(json!({"query": "мир", "shown": 2})), (2, true));
        assert_eq!((of(json!({"query": "мир 3"})), of(json!({}))), ((1, false), (4, false)));
    }
}
