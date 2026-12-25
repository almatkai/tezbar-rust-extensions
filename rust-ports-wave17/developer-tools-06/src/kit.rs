//! What the extensions of this lane share: a stack of screens, notices, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back costs no request.
//!
//! Fields of a screen that this file reads:
//! - `search`: the list has a search field; typed text arrives in `query`.
//! - `reload`: typing needs `App::load` as well, not only another drawing.
//! - `warning`: something went wrong beside the main work; it is shown once as a notice.
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// Rows drawn at first and added when the user scrolls to the end.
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

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String),
    /// Fetch again and show a success message.
    Changed(String),
    Push(Value),
}

pub struct Page {
    pub title: String,
    pub root: Value,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root }
    }
}

pub trait App: Sync {
    fn home(&self) -> Value;
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> Page;
    fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> impl Future<Output = Result<After, Fault>> + Send;
}

pub fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets a field of an object; anything else is left alone.
pub fn set(object: &mut Value, name: &str, value: impl Into<Value>) {
    if let Some(object) = object.as_object_mut() {
        object.insert(name.into(), value.into());
    }
}

/// Sets a property of a node.
pub fn prop(node: &mut Value, name: &str, value: impl Into<Value>) {
    if let Some(props) = node.get_mut("props") {
        set(props, name, value);
    }
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|stack| stack.last()).filter(|screen| screen.is_object()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state.get_mut("stack").and_then(Value::as_array_mut).and_then(|stack| stack.last_mut()) {
        *last = screen;
    }
}

async fn fill<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    let fault = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => json!({"title": fault.title, "message": fault.message, "settings": fault.settings}),
    };
    set(&mut screen, "fault", fault);
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![refresh(view)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["search"] == true {
        // The search field stays, so the user can also change the query.
        list(screen, "Search…", false, vec![ui::empty("List.EmptyView", title, message, &ids)])
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        detail(&markdown, ids)
    };
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let mut screen = top(state);
    let warning = screen.as_object_mut().and_then(|screen| screen.remove("warning"));
    if warning.is_some() {
        put(state, screen.clone());
    }
    let mut view = View::default();
    let mut page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if state["stack"].as_array().is_some_and(|stack| stack.len() > 1) {
        prop(&mut page.root, "backActionId", view.callback("back", Value::Null));
    }
    let reply = view.finish(state, &ui::clean_line(&page.title, 200), page.root);
    match warning.as_ref().and_then(Value::as_str) {
        Some(warning) => with_notice(reply, warning, false),
        None => reply,
    }
}

/// The view with a short notice on top of it.
pub fn with_notice(mut reply: Value, title: &str, success: bool) -> Value {
    let effects = ui::toast(title, "", success)["effects"].take();
    set(&mut reply, "effects", effects);
    reply
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            if !state.is_object() {
                *state = json!({});
            }
            set(state, "stack", json!([app.home()]));
            fill(app, ctx, state).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["search"] != true {
                return Ok(sdk::unchanged());
            }
            set(&mut screen, "query", ui::clean_line(text(payload, "searchText"), 2000));
            set(&mut screen, "shown", ROWS);
            let again = screen["reload"] == true;
            put(state, screen);
            if again {
                fill(app, ctx, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["search"] != true || screen["fault"].is_object() {
                return Ok(sdk::unchanged());
            }
            let more = shown(&screen).saturating_add(ROWS);
            set(&mut screen, "shown", more);
            put(state, screen);
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let host = |method: &'static str, params: Value| async move { ui::checked(ctx.host(method, params).await?, "Tezbar could not do that") };
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await,
        "paste" => host("host.clipboard.pasteText", json!({"text": data})).await.map(|_| sdk::unchanged()),
        "settings" => host("host.settings.open", json!({"section": "extensions"})).await.map(|_| sdk::unchanged()),
        _ => return None,
    })
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    // An action of an older drawing, such as a second key press, only draws the screen again.
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    if let Some(done) = common(ctx, &verb, &data).await {
        return done;
    }
    let after = match verb.as_str() {
        "back" => {
            if let Some(stack) = state.get_mut("stack").and_then(Value::as_array_mut).filter(|stack| stack.len() > 1) {
                stack.pop();
            }
            After::Redraw
        }
        "refresh" => After::Reload,
        "push" => After::Push(data),
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, &verb, data, payload, &mut screen).await;
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => return Ok(with_notice(draw(app, state), &format!("{}: {}", fault.title, fault.message), false)),
            }
        }
    };
    let said = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => None,
        After::Said(said) => Some(said),
        After::Reload => {
            fill(app, ctx, state).await;
            None
        }
        After::Changed(said) => {
            fill(app, ctx, state).await;
            Some(said)
        }
        After::Push(screen) => {
            if let Some(stack) = state.get_mut("stack").and_then(Value::as_array_mut) {
                stack.push(screen);
            }
            fill(app, ctx, state).await;
            None
        }
    };
    let reply = draw(app, state);
    Ok(match said {
        Some(said) => with_notice(reply, &said, true),
        None => reply,
    })
}

/// Asks before something that other people will notice or that cannot be undone.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

/// Keeps one value in the store of the extension.
pub async fn remember(ctx: &ExtensionContext, store: &str, name: String, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, store, move |saved| {
        set(saved, &name, value);
        Ok(())
    })
    .await
    .map(|_| ())
}

pub fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|count| usize::try_from(count).ok()).unwrap_or(ROWS)
}

/// Whether every word of the query is in the text.
pub fn matches(query: &str, hay: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

/// A list whose search field the extension answers itself. `hidden`: more rows can be drawn.
pub fn list(screen: &Value, hint: &str, hidden: bool, children: Vec<Value>) -> Value {
    ui::node(
        "List",
        json!({
            "__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": hint,
            "searchText": text(screen, "query"), "pagination": {"hasMore": hidden},
        }),
        children,
    )
}

/// The text of a list without rows: nothing exists, or nothing fits the query.
pub fn nothing(screen: &Value, title: &str, message: &str, ids: &[String]) -> Value {
    let query = text(screen, "query");
    if query.is_empty() {
        return ui::empty("List.EmptyView", title, message, ids);
    }
    ui::empty("List.EmptyView", "No Results", &format!("Nothing here matches “{}”.", ui::clean_line(query, 100)), ids)
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The strings of an array.
pub fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>) -> Value {
    json!({"tag": {"value": text.into(), "color": "secondaryText"}})
}

/// The app draws only a few of the built-in icons, so all of them are characters here.
pub fn icon(glyph: &str, tint: &str) -> Value {
    json!({"source": glyph, "tintColor": tint})
}

/// A row. Accessories without text are left out.
pub fn row(id: &str, title: &str, icon: Value, accessories: Vec<Value>, actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 400);
    let mut item = ui::list_item(id, if title.is_empty() { "Untitled" } else { &title }, "", None, actions);
    if !icon.is_null() {
        prop(&mut item, "icon", icon);
    }
    let kept: Vec<Value> = accessories
        .into_iter()
        .filter(|one| one["text"].as_str().or(one["tag"]["value"].as_str()).is_some_and(|said| !said.is_empty()))
        .collect();
    prop(&mut item, "accessories", kept);
    item
}

pub fn detail(markdown: &str, actions: Vec<String>) -> Value {
    ui::node("Detail", json!({"markdown": ui::bounded(markdown, 1_700_000), "actionIds": actions}), vec![])
}

/// The side panel of a row, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: &[(String, String)]) {
    let prefix = "List.Item.Detail.Metadata";
    let labels = facts
        .iter()
        .map(|(title, value)| {
            let label = json!({"title": ui::clean_line(title, 200), "text": ui::clean_line(value, 2000)});
            ui::node(&format!("{prefix}.Label"), label, vec![])
        })
        .collect();
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !facts.is_empty() {
        set(&mut panel, "metadata", ui::node(prefix, json!({}), labels));
    }
    set(item, "children", json!([panel]));
}

/// Text of somebody else as a code block: nothing in it can end the block.
pub fn fenced(body: &str, language: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{body}\n{fence}")
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    key(view, &["cmd"], "r");
    id
}

/// Gives the last added action a shortcut.
pub fn key(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        set(action, "shortcut", json!({"modifiers": modifiers, "key": key}));
    }
}

/// Adds an "open in the browser" action when the address is safe.
pub fn link(view: &mut View, ids: &mut Vec<String>, title: &str, url: &str) {
    if let Some(url) = web::safe_link(url) {
        ids.push(view.action(title, "open", url));
    }
}

/// Reads an answer up to `limit` bytes.
pub async fn body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while reading the answer")? {
        if body.len() + chunk.len() > limit {
            return Err("The answer is too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// All reasons of an error in one line, to tell a bad certificate from a missing network.
pub fn causes(error: &dyn std::error::Error) -> String {
    let mut said = error.to_string();
    let mut next = error.source();
    while let Some(cause) = next {
        said = format!("{said}: {cause}");
        next = cause.source();
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_match_word_by_word() {
        assert!(matches("мир А", "Привет\nМир a а") && !matches("мир нет", "Мир") && matches(" ", ""));
    }

    #[test]
    fn foreign_text_stays_in_its_block() {
        assert_eq!(fenced("a ``` b", "yaml"), "````yaml\na ``` b\n````");
        assert_eq!(fenced("", ""), "```\n\n```");
    }

    #[test]
    fn setting_never_panics() {
        for mut value in [json!(null), json!([1]), json!("a"), json!(3)] {
            let before = value.clone();
            set(&mut value, "a", 1);
            prop(&mut value, "a", 1);
            assert_eq!(value, before);
        }
        let mut node = json!({"props": {}});
        prop(&mut node, "a", 1);
        assert_eq!(node, json!({"props": {"a": 1}}));
        assert_eq!(top(&json!({"stack": [3]})), json!({}));
    }

    #[test]
    fn empty_accessories_disappear() {
        let item = row("1", " \n", Value::Null, vec![tag(""), note("5m"), tag("Ready")], vec![]);
        assert_eq!(item["props"]["title"], "Untitled");
        assert_eq!(item["props"]["accessories"], json!([{"text": "5m"}, {"tag": {"value": "Ready", "color": "secondaryText"}}]));
    }
}
