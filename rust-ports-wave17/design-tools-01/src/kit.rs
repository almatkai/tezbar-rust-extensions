//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any requests, so going back or redrawing costs nothing.
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// The side panel of a list row, and the one of a full page.
pub const SIDE: &str = "List.Item.Detail.Metadata";
pub const PAGE: &str = "Detail.Metadata";

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self::titled("Something Went Wrong", message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into() }
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    /// Fetch again.
    Reload,
    /// Redraw with a success message.
    Said(String, String),
    /// Fetch again and show a success message.
    Changed(String, String),
    Push(Value),
    /// Leave this screen for the one below, with a message there, and fetch that one again.
    Return(String, String),
    /// Leave this screen with a message. The one below is fetched again only if it is stale.
    Leave(String, String),
    /// Put another screen in the place of this one, with a message there.
    Swap(Value, String, String),
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// Fetches the next part of a long list.
    fn more(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        async { Ok(()) }
    }
    /// The app asked for a new drawing by the clock.
    fn tick(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send {
        async { Ok(After::Stay) }
    }
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    /// Whether `screen` has to be fetched again when the user comes back to it.
    fn stale(&self, _screen: &Value) -> bool {
        false
    }
    /// Search field, menu and columns of a list, which stay when loading it failed.
    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        searched(screen, "Search")
    }
    fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> impl Future<Output = Result<After, Fault>> + Send;
}

/// The properties of a list that this extension searches itself.
pub fn searched(screen: &Value, hint: &str) -> Value {
    json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"), "searchBarPlaceholder": hint})
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => json!({"title": fault.title, "message": fault.message}),
    };
    put(state, screen);
}

fn fault_root(app: &impl App, screen: &Value, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    let ids = vec![refresh(view)];
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        let kind = if screen["grid"] == true { "Grid" } else { "List" };
        let frame = app.frame(screen, view);
        ui::node(kind, frame, vec![ui::empty(&format!("{kind}.EmptyView"), title, message, &ids)])
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    (title.to_owned(), root)
}

fn draw(app: &impl App, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let (title, mut root) = if screen["fault"].is_object() { fault_root(app, &screen, &mut view) } else { app.draw(&screen, &mut view) };
    if depth > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &title, root)
}

fn leave(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    if !title.is_empty() {
        reply["effects"] = ui::toast(title, message, success)["effects"].take();
    }
    reply
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "settings" => settings(ctx, data.as_str().unwrap_or("extensions")).await,
        _ => return None,
    })
}

async fn settings(ctx: &ExtensionContext, section: &str) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": section})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:run-command" {
        *state = json!({"stack": [app.home(payload)]});
    }
    let mut screen = top(state);
    match op {
        "extension:run-command" => load(app, ctx, state).await,
        "extension:refresh-session" => {
            let after = app.tick(ctx, &mut screen).await;
            put(state, screen);
            return follow(app, ctx, state, after).await;
        }
        "extension:load-more" => {
            let after = app.more(ctx, &mut screen).await.map(|()| After::Redraw);
            put(state, screen);
            return follow(app, ctx, state, after).await;
        }
        "extension:search-text-changed" => {
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            put(state, screen);
            load(app, ctx, state).await;
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    if let Some(done) = common(ctx, &verb, &data).await {
        return Ok(done.unwrap_or_else(|error| ui::toast("That Did Not Work", &error, false)));
    }
    let after = match verb.as_str() {
        "back" => {
            leave(state);
            Ok(if app.stale(&top(state)) { After::Reload } else { After::Redraw })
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
    follow(app, ctx, state, after).await
}

async fn follow<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, after: Result<After, Fault>) -> CoreResult {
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
        Ok(After::Return(title, message)) => {
            leave(state);
            load(app, ctx, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
        Ok(After::Leave(title, message)) => {
            leave(state);
            if app.stale(&top(state)) {
                load(app, ctx, state).await;
            }
            with_toast(draw(app, state), &title, &message, true)
        }
        Ok(After::Swap(screen, title, message)) => {
            put(state, screen);
            load(app, ctx, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

/// Asks before something that cannot be undone or that others will notice.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
                "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
            }),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

/// Changes a store and hands back what the change returned.
pub async fn change<T: Send + 'static>(ctx: &ExtensionContext, store: &str, work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    sdk::update_store(ctx, store, move |value| {
        let _ = send.send(work(value)?);
        Ok(())
    })
    .await?;
    receive.recv().map_err(|error| error.to_string())
}

/// A read. Rate limits and server trouble are waited out once; use it for reads only.
pub async fn read(request: impl Fn() -> web::Request) -> Result<web::Reply, String> {
    let reply = request().send().await?;
    let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    if !matches!(reply.status, 429 | 502 | 503 | 504) || asked > 3 {
        return Ok(reply);
    }
    let wait = if cfg!(feature = "fixture-network") { 20 } else { 300.max(asked * 1000) };
    tokio::time::sleep(Duration::from_millis(wait)).await;
    request().send().await
}

/// What a failed status means, in words. `service` starts the sentences.
pub fn refused(status: u16, service: &str) -> Fault {
    let (title, message) = match status {
        401 => ("Not Signed In", format!("{service} did not accept the sign-in.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not have this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {status}). Try again later.")),
        _ => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Fault::titled(title, message)
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Whether every word of the query is in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let hay = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

/// A list row. Outside text is cut to one line.
pub fn row(id: &str, title: &str, subtitle: &str, icon: &str, notes: &[&str], actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 300);
    let mut item = ui::list_item(id, if title.is_empty() { "Untitled" } else { &title }, &ui::clean_line(subtitle, 300), None, actions);
    if !icon.is_empty() {
        item["props"]["icon"] = json!(icon);
    }
    item["props"]["accessories"] = notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": n})).collect();
    item
}

/// A line of a panel; `prefix` is `SIDE` or `PAGE`.
pub fn fact(prefix: &str, title: &str, value: &str) -> Value {
    ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(value, 1000)}), vec![])
}

/// A line of small labels, each with a colour or an empty text for none.
pub fn tags(prefix: &str, title: &str, labels: &[(&str, &str)]) -> Value {
    let kind = format!("{prefix}.TagList.Item");
    let labels = labels.iter().map(|(text, colour)| {
        let props = if colour.is_empty() { json!({"text": text}) } else { json!({"text": text, "color": colour}) };
        ui::node(&kind, props, vec![])
    });
    ui::node(&format!("{prefix}.TagList"), json!({"title": title}), labels.collect())
}

/// Puts a side panel next to a list row, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, lines: Vec<Value>) {
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node(SIDE, json!({}), lines);
    item["children"] = json!([panel]);
}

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

/// The app keeps what was typed in a field for as long as its id stays the same. A form that has
/// to show other values starts a new round, which gives every field a new id.
pub fn restart(screen: &mut Value, values: Value) {
    let round = screen["round"].as_u64().unwrap_or(0) + 1;
    (screen["round"], screen["values"]) = (json!(round), values);
    screen["errors"] = Value::Null;
}

/// The values of a form by the names used in `field`. They are kept on the screen too.
pub fn typed(payload: &Value, screen: &mut Value) -> Value {
    let given = payload["formValues"].as_object().into_iter().flatten();
    let given = given.filter(|(id, _)| !id.starts_with('_')).map(|(id, value)| (id.split('~').next().unwrap_or(id).to_owned(), value.clone()));
    let values = Value::Object(given.collect());
    (screen["values"], screen["errors"]) = (values.clone(), Value::Null);
    values
}

/// Marks the wrong fields. The first problem is also the message.
pub fn wrong(screen: &mut Value, problems: Vec<(&str, String)>) -> Result<(), Fault> {
    let Some((_, first)) = problems.first().cloned() else { return Ok(()) };
    screen["errors"] = Value::Object(problems.into_iter().map(|(id, said)| (id.to_owned(), json!(said))).collect());
    Err(Fault::titled("Check the Form", first))
}

/// A form field. A value typed before a failed attempt comes back from `screen`.
/// `options` in `extra` are pairs of value and title.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: impl Into<Value>, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let round = screen["round"].as_u64().unwrap_or(0);
    let name = if round == 0 { id.to_owned() } else { format!("{id}~{round}") };
    let mut props = json!({"id": name, "title": title, "defaultValue": if typed.is_null() { default.into() } else { typed.clone() }});
    if let Some(said) = screen["errors"][id].as_str() {
        props["error"] = json!(said);
    }
    let mut children = vec![];
    for (name, value) in extra.as_object().into_iter().flatten() {
        if name == "options" {
            let item = format!("Form.{kind}.Item");
            children = array(value).iter().map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![])).collect();
        } else {
            props[name] = value.clone();
        }
    }
    ui::node(&format!("Form.{kind}"), props, children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// A drawing as an address for images.
pub fn svg_uri(svg: &str) -> String {
    use base64::Engine;
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// A short random name for something that is saved.
pub fn fresh_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        bytes = chrono::Utc::now().timestamp_micros().to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_counts() {
        assert!(matches("мир А", &["Привет", "Мир a а"]) && !matches("мир нет", &["Мир"]) && matches(" ", &[]));
        assert_eq!((plural(1, "file"), plural(0, "file")), ("1 file".into(), "0 files".into()));
        assert_eq!(svg_uri("abc"), "data:image/svg+xml;base64,YWJj");
        assert!(fresh_id().len() == 16 && fresh_id() != fresh_id());
        assert_eq!(strings(&json!(["a", 1, "б"])), ["a", "б"]);
    }

    #[test]
    fn a_failed_status_becomes_a_sentence() {
        for status in [302, 401, 403, 404, 418, 429, 503] {
            assert!(refused(status, "The API").message.starts_with("The API"), "{status}");
        }
    }

    #[test]
    fn a_form_keeps_what_was_typed_until_a_new_round() {
        let mut screen = json!({});
        let payload = json!({"formValues": {"a": "typed", "_focusedField": "a"}});
        assert_eq!(typed(&payload, &mut screen), json!({"a": "typed"}));
        let options = json!({"options": [["x", "X"]], "placeholder": "p"});
        assert_eq!(field("TextField", "a", "A", &screen, "d", options.clone())["props"]["defaultValue"], "typed");
        let node = field("Dropdown", "b", "B", &screen, "x", options);
        assert_eq!((&node["props"]["defaultValue"], &node["children"][0]["props"]["title"]), (&json!("x"), &json!("X")));
        restart(&mut screen, json!({}));
        let node = field("TextField", "a", "A", &screen, "d", json!({}));
        assert_eq!((&node["props"]["id"], &node["props"]["defaultValue"]), (&json!("a~1"), &json!("d")));
        assert_eq!(typed(&json!({"formValues": {"a~1": "я"}}), &mut screen)["a"], "я");
        assert!(wrong(&mut screen, vec![]).is_ok());
        assert_eq!(wrong(&mut screen, vec![("a", "Bad".into())]).unwrap_err().message, "Bad");
        assert_eq!(field("TextField", "a", "A", &screen, "d", json!({}))["props"]["error"], "Bad");
    }
}
