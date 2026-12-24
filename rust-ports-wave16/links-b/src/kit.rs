//! What the extensions share: a stack of screens, API answers, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//! Adapted from `rust-ports-wave15/small-links/src/kit.rs`.
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::future::Future;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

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

/// For commands without a view, which can only say what is wrong.
impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        fault.message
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
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            put(state, screen);
            // The next letter cancels this call, so a word typed at once is one request.
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            load(app, ctx, state).await;
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["more"] != true {
                return Ok(sdk::unchanged());
            }
            screen["appending"] = json!(true);
            app.load(ctx, &mut screen).await.map_err(|fault| fault.message)?;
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

/// A full http or https address, or `None` for anything else.
pub fn web_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let single = !raw.is_empty() && !raw.chars().any(char::is_whitespace);
    web::safe_link(raw).filter(|_| single)
}

/// A web address from a form or an argument. `example.com` gets `https://`.
pub fn typed_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.contains("://") {
        return web_url(raw);
    }
    let host = raw.split(['/', '?', '#']).next().unwrap_or_default();
    (host.contains('.') || host.starts_with("localhost")).then(|| web_url(&format!("https://{raw}")))?
}

/// The text selected in the program underneath, or `None` if there is none.
pub async fn selected(ctx: &ExtensionContext) -> Option<String> {
    // The launcher has the focus, so it goes away first. A refusal only means no selection.
    if ctx.host("host.window.visibility", json!({"visible": false})).await.is_ok() {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
    read_text(ctx, true).await.ok().filter(|text| !text.trim().is_empty())
}

/// The same for a command that shows a view, which has to come back afterwards.
pub async fn selected_behind(ctx: &ExtensionContext) -> Option<String> {
    let found = selected(ctx).await;
    let _ = ctx.host("host.window.visibility", json!({"visible": true})).await;
    found
}

/// A setting that is not a key, such as the ID of a table.
pub fn setting(payload: &Value, name: &str, missing: &str) -> Result<String, Fault> {
    let value = text(&payload["preferences"], name).trim();
    let fine = !value.is_empty() && value.len() <= 1000 && !value.chars().any(char::is_control);
    fine.then(|| value.to_owned()).ok_or_else(|| Fault::setup(missing))
}

/// A web address from the settings that contains a key, such as a webhook. The second part is
/// the piece that must not appear in messages.
pub fn webhook(payload: &Value, name: &str, missing: &str) -> Result<(String, String), Fault> {
    let raw = setting(payload, name, missing)?;
    let link = web_url(&raw).filter(|link| link.starts_with("https://")).ok_or_else(|| Fault::setup(missing))?;
    let secret = link.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
    Ok((link, secret))
}

/// A key from the settings that is safe to send in a header.
pub fn key(payload: &Value, name: &str, missing: &str) -> Result<String, Fault> {
    let key = text(&payload["preferences"], name).trim();
    let fine = !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic());
    fine.then(|| key.to_owned()).ok_or_else(|| Fault::setup(missing))
}

/// What a service says is wrong, in the shapes the services of this lane use, without `secret`.
fn reason(body: &Value, secret: &str) -> String {
    // Either {"field": ["..."]} or a list of such objects.
    let errors = if body["errors"].is_array() { &body["errors"][0] } else { &body["errors"] };
    let first = errors.as_object().and_then(|e| e.values().next());
    let detailed = first.map(|f| array(f).iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ")).unwrap_or_default();
    let first = body["messages"][0].as_str().unwrap_or_default();
    let said = [detailed.as_str(), text(body, "error"), text(&body["error"], "message"), first, text(body, "detail"), text(body, "message")];
    let said = said.into_iter().find(|s| !s.trim().is_empty()).unwrap_or_default();
    // Blank the key before cutting, so that no half of it is left at the end.
    let said = ui::clean_line(said, 10_000);
    let said = if secret.is_empty() { said } else { said.replace(secret, "***") };
    ui::bounded(&said, 300)
}

/// The JSON of a good answer, or the reason for a bad one without the user's key in it.
pub fn answer(reply: web::Reply, secret: &str) -> Result<Value, Fault> {
    if reply.ok() {
        if reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        return reply.json().map_err(Fault::from);
    }
    let said = reason(&reply.json().unwrap_or_default(), secret);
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

/// How many rows of a long list are shown at a time.
const STEP: usize = 100;

/// Whether only the search text changed or more rows are wanted, for a screen that already has
/// everything in `screen["all"]`. A refresh asks the service again.
pub fn only_searching(screen: &Value) -> bool {
    screen["all"].is_array() && (screen["appending"] == true || text(screen, "query") != text(screen, "asked"))
}

/// Picks the rows of `screen["all"]` that match the search text and shows the first of them.
pub fn narrow(screen: &mut Value, matches: impl Fn(&Value, &str) -> bool) {
    let shown = if screen["appending"] == true { array(&screen["rows"]).len() + STEP } else { STEP };
    let query = text(screen, "query").to_owned();
    let mut found: Vec<Value> = array(&screen["all"]).iter().filter(|row| matches(row, &query)).take(shown + 1).cloned().collect();
    screen["more"] = json!(found.len() > shown);
    found.truncate(shown);
    screen["rows"] = Value::Array(found);
    screen["asked"] = json!(query);
}

/// Whether every word of the search text occurs in one of the texts.
pub fn contains(query: &str, texts: &[&str]) -> bool {
    let texts: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
    query.to_lowercase().split_whitespace().all(|word| texts.iter().any(|text| text.contains(word)))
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

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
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

pub fn form(title: &str, children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"navigationTitle": title, "actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// A block of code that its content cannot end.
pub fn fenced(content: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{content}\n{fence}")
}
/// Replaces the HTML entities that occur in page titles.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let decoded = rest.split_once(';').and_then(|(code, after)| {
            let number = |digits: &str| match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => digits.parse().ok(),
            };
            let decoded = match code {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "lsquo" | "rsquo" => Some('\''),
                "ldquo" => Some('\u{201c}'),
                "rdquo" => Some('\u{201d}'),
                "laquo" => Some('\u{ab}'),
                "raquo" => Some('\u{bb}'),
                "nbsp" => Some(' '),
                "hellip" => Some('\u{2026}'),
                "mdash" => Some('\u{2014}'),
                "ndash" => Some('\u{2013}'),
                "middot" => Some('\u{b7}'),
                _ => code.strip_prefix('#').and_then(number).and_then(char::from_u32),
            };
            decoded.map(|decoded| (decoded, after))
        });
        match decoded {
            Some((decoded, after)) => {
                out.push(decoded);
                rest = after;
            }
            None => out.push('&'),
        }
    }
    out + rest
}
/// A submitted text field without the spaces around it.
pub fn typed<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_looked_for_in_any_answer() {
        assert!(rows(&json!({"data": [1]})["data"]).is_ok_and(|rows| rows == [json!(1)]));
        for odd in [json!([1]), json!("x"), json!(null), json!({"data": {}})] {
            assert!(rows(&odd["data"]).is_err(), "{odd}");
        }
    }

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
        let listed = answer(reply(422, r#"{"message": "invalid", "errors": [{"type": ["Unknown"]}]}"#), "").unwrap_err();
        assert_eq!(listed.message, "The service says: Unknown");
        assert!(answer(reply(401, ""), "").unwrap_err().settings);
        assert!(answer(reply(403, r#"{"error": {"message": "Not verified"}}"#), "").unwrap_err().message.contains("Not verified"));
        assert!(answer(reply(503, r#"{"message": "x"}"#), "").unwrap_err().message.contains("HTTP 503"));
        assert!(answer(reply(429, r#"{"message": "x"}"#), "").unwrap_err().message.contains("rate limiting"));
    }

    #[test]
    fn a_long_list_is_searched_and_paged_here() {
        let mut screen = json!({"all": (0..250).map(|n| json!({"n": format!("Row {n}")})).collect::<Vec<_>>()});
        let by_name = |row: &Value, query: &str| contains(query, &[text(row, "n")]);
        assert!(!only_searching(&screen), "The first look has to load");
        narrow(&mut screen, by_name);
        assert_eq!((array(&screen["rows"]).len(), &screen["more"]), (100, &json!(true)));
        screen["appending"] = json!(true);
        assert!(only_searching(&screen));
        narrow(&mut screen, by_name);
        narrow(&mut screen, by_name);
        assert_eq!((array(&screen["rows"]).len(), &screen["more"]), (250, &json!(false)));
        screen["appending"] = json!(false);
        screen["query"] = json!("24 ROW");
        assert!(only_searching(&screen));
        narrow(&mut screen, by_name);
        assert_eq!(array(&screen["rows"]).len(), 13);
        assert!(!only_searching(&screen), "A refresh has to load");
    }

    #[test]
    fn a_webhook_needs_https_and_hides_its_key() {
        let with = |raw: &str| webhook(&json!({"preferences": {"api": raw}}), "api", "Set it");
        assert_eq!(with(" https://a.example/save/k1/ "), Ok(("https://a.example/save/k1/".into(), "k1".into())));
        for bad in ["", "http://a.example/save/k1", "nonsense", "https://a.example/a b"] {
            assert_eq!(with(bad), Err(Fault::setup("Set it")), "{bad}");
        }
    }

    #[test]
    fn values_cannot_leave_their_block() {
        assert_eq!(fenced("a"), "```\na\n```");
        assert_eq!(fenced("x````y"), "`````\nx````y\n`````");
        assert!(fenced("").starts_with("```"));
    }
    #[test]
    fn entities_are_decoded_and_other_ampersands_stay() {
        assert_eq!(unescape("a &amp; b &#1055;&#x1F600; &quot;c&quot;"), "a & b \u{41f}\u{1f600} \"c\"");
        for same in ["", "&", "a & b; c", "&#99999999;", "&nope;", "R&D"] {
            assert_eq!(unescape(same), same);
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
    fn web_addresses_are_told_from_other_text() {
        assert_eq!(web_url(" https://example.com/a \n").as_deref(), Some("https://example.com/a"));
        for bad in ["", "example.com", "mailto:a@b.co", "file:///etc/passwd", "https://a.co b", "https://u:p@a.co", "Привет 🙂"] {
            assert_eq!(web_url(bad), None, "{bad}");
        }
        assert_eq!(typed_url("example.com/a?b=c").as_deref(), Some("https://example.com/a?b=c"));
        assert_eq!(typed_url("http://example.com").as_deref(), Some("http://example.com/"));
        for bad in ["", "example", "ftp://example.com", "hello world.txt", "javascript:alert(1.5)"] {
            assert_eq!(typed_url(bad), None, "{bad}");
        }
    }
}
