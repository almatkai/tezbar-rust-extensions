//! What the ten extensions share: a stack of screens, API answers, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::future::Future;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

pub const ROWS: usize = 100;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { message, settings: false }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn setup(message: impl Into<String>) -> Self {
        Self { message: message.into(), settings: true }
    }
}

/// What to do after an action.
pub enum After {
    Redraw,
    Said(String),
    Reload,
    /// Fetch again and show a success message.
    Changed(String),
    Push(Value),
    /// Put another screen in place of this one and show a success message.
    Swap(Value, String),
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String),
    Reply(Value),
}

pub trait App: Sync {
    fn home(&self, command: &str) -> Value;
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The title and the root node.
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> impl Future<Output = Result<After, Fault>> + Send;
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

/// Leaves the top screen, unless it is the only one.
fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    screen["appending"] = json!(false);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => json!({"message": fault.message, "settings": fault.settings}),
    };
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    let settings = fault["settings"] == true;
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if settings {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    let title = if settings { "Check the Settings" } else { "Could Not Load This" };
    let message = text(fault, "message");
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({"__hasServerSearch": true, "filtering": false}))
    } else {
        let markdown = format!("# {title}\n\n{}", ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    (title.into(), root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let (title, mut root) = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if depth > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &title, root)
}

fn with_toast(mut reply: Value, message: &str) -> Value {
    reply["effects"] = ui::toast(message, "", true)["effects"].take();
    reply
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["stack"] = json!([app.home(command)]);
            load(app, ctx, state).await;
        }
        "extension:refresh-session" => {
            if top(state)["polls"] != true {
                return Ok(sdk::unchanged());
            }
            load(app, ctx, state).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["shown"] = json!(ROWS);
            let (local, server) = (screen["local"] == true, screen["server"] == true);
            put(state, screen);
            if server {
                load(app, ctx, state).await;
            } else if !local {
                return Ok(sdk::unchanged());
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["local"] == true {
                screen["shown"] = json!(shown(&screen) + ROWS);
            } else if screen["more"] == true {
                screen["appending"] = json!(true);
                app.load(ctx, &mut screen).await.map_err(|fault| fault.message)?;
            } else {
                return Ok(sdk::unchanged());
            }
            put(state, screen);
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
    let after = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, text(&data, "text"), text(&data, "said")).await,
        "settings" => {
            let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
            ui::checked(reply, "Tezbar could not open the settings")?;
            return Ok(sdk::unchanged());
        }
        "back" => {
            pop(state);
            // Something below was changed from a screen above it.
            if state["stale"].take() == true { After::Reload } else { After::Redraw }
        }
        "refresh" => After::Reload,
        "push" => After::Push(data),
        // A dropdown: remember the choice, then redraw, or reload if the service filters.
        "set" | "set-load" => {
            let mut screen = top(state);
            screen[text(&data, "key")] = payload["formValues"]["value"].clone();
            screen["shown"] = json!(ROWS);
            put(state, screen);
            if verb == "set" { After::Redraw } else { After::Reload }
        }
        _ => {
            let mut screen = top(state);
            // After an error the view, what was typed and the action ids stay as they were.
            let after = app.act(ctx, &verb, data, payload, &mut screen).await.map_err(|fault| fault.message)?;
            put(state, screen);
            after
        }
    };
    let said = match after {
        After::Reply(reply) => return Ok(reply),
        After::Redraw => None,
        After::Said(said) => Some(said),
        After::Reload => {
            load(app, ctx, state).await;
            None
        }
        After::Changed(said) => {
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            Some(said)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            None
        }
        After::Swap(screen, said) => {
            put(state, screen);
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            Some(said)
        }
        After::Done(said) => {
            pop(state);
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            Some(said)
        }
    };
    let reply = draw(app, state);
    Ok(match said {
        Some(said) if !said.is_empty() => with_toast(reply, &said),
        _ => reply,
    })
}

/// Asks before something that cannot be undone or that leaves this computer.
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
    Ok(reply["response"].as_u64() == Some(1))
}

/// Text from the clipboard or, with `selection`, from the program in front.
pub async fn read_text(ctx: &ExtensionContext, selection: bool) -> Result<String, String> {
    let reply = match selection {
        true => ctx.host("host.selection.read", json!({"kind": "text"})).await,
        false => ctx.host("host.clipboard.read", json!({"format": "text"})).await,
    };
    let source = if selection { "selection" } else { "clipboard" };
    let reply = reply.map_err(|_| format!("Tezbar could not read the {source}"))?;
    Ok(reply.as_str().unwrap_or_default().to_owned())
}

/// Closing the launcher is a courtesy after the real work, so a refusal is not an error.
pub async fn hide(ctx: &ExtensionContext) {
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
}

/// The history an upload extension keeps in its private store.
pub async fn stored(ctx: &ExtensionContext, store: &str) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, store).await.map_err(|_| "The history could not be read")?;
    Ok(array(&store["rows"]).to_vec())
}

pub async fn change_stored(ctx: &ExtensionContext, store: &str, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let saved = sdk::update_store(ctx, store, move |store| {
        let mut rows = array(&store["rows"]).to_vec();
        edit(&mut rows);
        store["rows"] = json!(rows);
        Ok(())
    });
    saved.await.map(|_| ()).map_err(|_| "The history could not be saved".into())
}

/// A key from the settings that is safe to send in a header.
pub fn key(payload: &Value, name: &str, missing: &str) -> Result<String, Fault> {
    let key = text(&payload["preferences"], name).trim();
    let fine = !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic());
    fine.then(|| key.to_owned()).ok_or_else(|| Fault::setup(missing))
}

/// What a service says is wrong, in the shapes the services of this lane use.
fn reason(body: &Value) -> String {
    let first = body["errors"].as_object().and_then(|e| e.values().next());
    let detailed = first.map(|f| array(f).iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ")).unwrap_or_default();
    let said = [detailed.as_str(), text(body, "error"), text(&body["error"], "message"), text(body, "message")];
    let said = said.into_iter().find(|s| !s.trim().is_empty()).unwrap_or_default();
    ui::clean_line(said, 300)
}

/// The JSON of a good answer, or the reason for a bad one without the user's key in it.
fn answer(reply: web::Reply, secret: &str) -> Result<Value, Fault> {
    if reply.ok() {
        if reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        return reply.json().map_err(Fault::from);
    }
    let mut said = reason(&reply.json().unwrap_or_default());
    if !secret.is_empty() {
        said = said.replace(secret, "***");
    }
    match reply.status {
        401 => Err(Fault::setup("The service rejected your key. Check it in the extension settings.")),
        403 if !said.is_empty() => Err(Fault::setup(format!("The service refused this: {said}"))),
        403 => Err(Fault::setup("The service refused this. Check what your key is allowed to do.")),
        400..=422 if !said.is_empty() => Err(format!("The service says: {said}").into()),
        _ => Err(reply.success().err().unwrap_or_default().into()),
    }
}

pub async fn read(request: web::Request, secret: &str) -> Result<Value, Fault> {
    answer(request.send().await?, secret)
}

/// A change. It is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request, secret: &str) -> Result<Value, Fault> {
    let sent = request.send().await;
    let reply = sent.map_err(|error| format!("{error} The change may still have gone through; look before trying again."))?;
    answer(reply, secret)
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The list a service answered with. Anything else means its format changed.
pub fn rows(value: &Value) -> Result<Vec<Value>, Fault> {
    match value {
        Value::Array(rows) => Ok(rows.clone()),
        _ => Err("The service answered in a format this extension does not know".into()),
    }
}

/// Appends the next page, or replaces what was there.
pub fn collect(screen: &mut Value, rows: Vec<Value>) {
    if screen["appending"] == true {
        if let Some(old) = screen["rows"].as_array_mut() {
            old.extend(rows);
            return;
        }
    }
    screen["rows"] = Value::Array(rows);
}

fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().map_or(ROWS, |n| n as usize)
}

/// For a `local` screen: the rows whose `words` contain the search, as many as are shown now,
/// and whether there are more.
pub fn matching<'a>(screen: &Value, rows: Vec<&'a Value>, words: impl Fn(&Value) -> String) -> (Vec<&'a Value>, bool) {
    let query = text(screen, "query").to_lowercase();
    let mut found: Vec<_> = rows
        .into_iter()
        .filter(|row| {
            let words = words(row).to_lowercase();
            query.split_whitespace().all(|part| words.contains(part))
        })
        .collect();
    let more = found.len() > shown(screen);
    found.truncate(shown(screen));
    (found, more)
}

/// The properties of a list this extension searches and pages itself.
pub fn searched(placeholder: &str, more: bool) -> Value {
    json!({"searchBarPlaceholder": placeholder, "__hasServerSearch": true, "filtering": false, "pagination": {"hasMore": more}})
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn local_time(time: Option<DateTime<Local>>) -> String {
    time.map(|t| t.format("%b %-d, %Y %H:%M").to_string()).unwrap_or_default()
}

pub fn stamp(raw: &str) -> String {
    local_time(DateTime::parse_from_rfc3339(raw).ok().map(|t| t.with_timezone(&Local)))
}

pub fn millis(ms: i64) -> String {
    local_time(DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&Local)))
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

pub fn is_email(raw: &str) -> bool {
    let plain = !raw.chars().any(|c| c.is_whitespace() || c.is_control());
    plain && raw.split_once('@').is_some_and(|(user, host)| {
        let dotted = host.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && !end.is_empty());
        !user.is_empty() && !host.contains('@') && dotted
    })
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

pub fn light(text: &str, on: bool) -> Value {
    tag(text, if on { "green" } else { "red" })
}

pub fn row(id: &str, title: &str, subtitle: &str, accessories: Vec<Value>, actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 300);
    let title = if title.is_empty() { "Untitled" } else { &title };
    let mut item = ui::list_item(id, title, &ui::clean_line(subtitle, 300), None, actions);
    let filled = |a: &Value| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty());
    item["props"]["accessories"] = accessories.into_iter().filter(filled).collect();
    item
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// A page of text with actions.
pub fn page(markdown: &str, actions: Vec<String>) -> Value {
    ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
}

/// The side panel of a list item, for a List with `isShowingDetail`. Empty values are left out.
pub fn aside(item: &mut Value, markdown: &str, rows: &[(&str, String)]) {
    let labels = rows.iter().filter(|(_, value)| !value.is_empty()).map(|(title, value)| {
        let value = ui::clean_line(value, 1000);
        ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": value}), vec![])
    });
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), labels.collect());
    item["children"] = json!([panel]);
}

/// Text that is shown exactly as it is.
pub fn code(raw: &str, max: usize) -> String {
    let clean = ui::bounded(raw, max);
    let longest = clean.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let cut = if raw.len() > max { "\n\nOnly the first part is shown." } else { "" };
    format!("{fence}\n{clean}\n{fence}{cut}")
}

/// An action that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": ["cmd"], "key": "r"});
    }
    id
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A dropdown over a list whose choice is kept in `screen[key]`.
pub fn choice(view: &mut View, tooltip: &str, key: &str, selected: &str, reload: bool, options: &[(&str, &str)]) -> Value {
    let mut node = view.dropdown(tooltip, selected, "", options.iter().copied());
    node["props"]["actionId"] = json!(view.callback(if reload { "set-load" } else { "set" }, json!({"key": key})));
    node
}

/// A form field. `extra` holds more properties, and `options` as pairs of value and title.
pub fn field(kind: &str, id: &str, title: &str, extra: Value) -> Value {
    let mut props = json!({"id": id, "title": title});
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

/// A form dropdown that changes which other fields the form has.
pub fn switch(view: &mut View, id: &str, title: &str, selected: &str, options: Value) -> Value {
    let callback = view.callback("set", json!({"key": id}));
    field("Dropdown", id, title, json!({"value": selected, "actionId": callback, "options": options}))
}

pub fn form(title: &str, children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"navigationTitle": title, "actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// A submitted text field without the spaces around it.
pub fn typed<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() }
    }

    #[test]
    fn answers_explain_themselves_without_the_key() {
        assert_eq!(answer(reply(204, ""), "k"), Ok(Value::Null));
        assert_eq!(answer(reply(200, "[1]"), "k"), Ok(json!([1])));
        assert!(answer(reply(200, "<html>"), "k").is_err_and(|f| f.message.contains("invalid JSON")));
        let echoed = answer(reply(400, r#"{"error": "bad key sk-1"}"#), "sk-1").unwrap_err();
        assert_eq!(echoed.message, "The service says: bad key ***");
        let field = answer(reply(422, r#"{"message": "invalid", "errors": {"name": ["Too long", "Taken"]}}"#), "").unwrap_err();
        assert_eq!(field.message, "The service says: Too long; Taken");
        assert!(answer(reply(401, ""), "").unwrap_err().settings);
        assert!(answer(reply(403, r#"{"error": {"message": "Not verified"}}"#), "").unwrap_err().message.contains("Not verified"));
        assert!(answer(reply(503, r#"{"message": "x"}"#), "").unwrap_err().message.contains("HTTP 503"));
        assert!(answer(reply(429, r#"{"message": "x"}"#), "").unwrap_err().message.contains("rate limiting"));
    }

    #[test]
    fn a_list_is_looked_for_in_any_answer() {
        assert_eq!(rows(&json!({"data": [1]})["data"]), Ok(vec![json!(1)]));
        for odd in [json!([1]), json!("x"), json!(null), json!({"data": {}})] {
            assert!(rows(&odd["data"]).is_err(), "{odd}");
        }
    }

    #[test]
    fn keys_must_fit_a_header() {
        let with = |raw: &str| key(&json!({"preferences": {"k": raw}}), "k", "Set it");
        assert_eq!(with(" abc \n"), Ok("abc".into()));
        for bad in ["", "  ", "a b", "ключ", "a\r\nX: y"] {
            assert_eq!(with(bad), Err(Fault::setup("Set it")), "{bad}");
        }
    }

    #[test]
    fn addresses_are_checked() {
        for good in ["a@b.co", "имя+тег@почта.рф", "a@b.c.d"] {
            assert!(is_email(good), "{good}");
        }
        for bad in ["", "a", "a@b", "@b.co", "a@.co", "a@b.", "a b@c.de", "a@b@c.de", "a@b.co\n"] {
            assert!(!is_email(bad), "{bad}");
        }
    }

    #[test]
    fn local_search_pages_and_ignores_case() {
        let rows: Vec<Value> = (0..250).map(|n| json!(format!("Почта {n}"))).collect();
        let words = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let (found, more) = matching(&json!({"query": "ПОЧТА", "shown": 200}), rows.iter().collect(), words);
        assert_eq!((found.len(), more), (200, true));
        let (found, more) = matching(&json!({"query": "249 почта"}), rows.iter().collect(), words);
        assert_eq!((found.len(), more), (1, false));
    }

    #[test]
    fn code_cannot_escape_its_fence() {
        let shown = code("a\n````\n# not a heading", 1000);
        assert!(shown.starts_with("`````\n") && shown.ends_with("\n`````"), "{shown}");
        assert!(code("аб\u{1F600}в", 5).contains("аб\n"));
    }
}
