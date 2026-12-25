//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any requests, so going back or redrawing costs nothing.
use crate::jobs;
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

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

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        format!("{}: {}", fault.title, fault.message)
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
    /// Leave this screen for the one below, with a message there.
    Back(String, String),
    /// The same, and fetch the screen below again.
    Return(String, String),
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// Fetches the next part of a long list.
    fn more(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        async { Ok(()) }
    }
    /// The app asked for a new drawing, by the clock or because of `ctx.invalidate`.
    fn tick(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send {
        async { Ok(After::Stay) }
    }
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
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
    let mut reply = view.finish(state, &title, root);
    reply["refreshMs"] = screen["poll"].clone();
    reply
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

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// Shows a file in Finder or File Explorer.
pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    let reply = ctx.host("host.shell.reveal", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not show that file")?;
    Ok(sdk::unchanged())
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "reveal" => reveal(ctx, data.as_str().unwrap_or_default()).await,
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = text(payload, "sessionId");
    if op == "extension:run-command" {
        state["stack"] = json!([app.home(payload)]);
    }
    let mut screen = top(state);
    screen["session"] = json!(session);
    put(state, screen.clone());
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
        "extension:dispose-session" => {
            jobs::forget(session);
            return Ok(sdk::unchanged());
        }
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
        "back" => Ok(After::Back(String::new(), String::new())),
        "refresh" => Ok(After::Reload),
        "push" => Ok(After::Push(data)),
        "cancel-job" => {
            jobs::cancel(text(payload, "sessionId"));
            Ok(After::Redraw)
        }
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
        Ok(After::Push(mut screen)) => {
            screen["session"] = top(state)["session"].clone();
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            draw(app, state)
        }
        Ok(After::Back(title, message)) => {
            leave(state);
            with_toast(draw(app, state), &title, &message, true)
        }
        Ok(After::Return(title, message)) => {
            leave(state);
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

/// Whether every word of the query is in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let hay = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

/// A time from a service, shown in the time zone of this computer.
pub fn moment(raw: &str) -> String {
    let at = chrono::DateTime::parse_from_rfc3339(raw.trim());
    at.map(|at| at.with_timezone(&chrono::Local).format("%b %-d, %Y at %H:%M").to_string()).unwrap_or_default()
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

/// The side panel of a list row, for a List with `isShowingDetail`. Empty values are left out,
/// and a row with a title alone is a heading.
pub fn aside(item: &mut Value, markdown: &str, rows: &[(String, String)]) {
    let prefix = "List.Item.Detail.Metadata";
    let labels = rows.iter().map(|(title, value)| {
        let kind = format!("{prefix}.Label");
        ui::node(&kind, json!({"title": title, "text": ui::clean_line(value, 1000)}), vec![])
    });
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), labels.collect());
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

/// A form field. A value typed before a failed attempt comes back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: &str, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let mut props = json!({"id": id, "title": title, "defaultValue": if typed.is_null() { json!(default) } else { typed.clone() }});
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

/// Runs `work` for every item, at most `limit` at a time, and answers in the order given.
pub async fn fan_out<T, R, F, Fut>(items: Vec<T>, limit: usize, work: F) -> Vec<R>
where
    R: Send + 'static,
    F: Fn(T) -> Fut,
    Fut: Future<Output = R> + Send + 'static,
{
    let mut waiting = items.into_iter().enumerate();
    let mut running = tokio::task::JoinSet::new();
    let mut done = vec![];
    loop {
        while running.len() < limit {
            let Some((index, item)) = waiting.next() else { break };
            let job = work(item);
            running.spawn(async move { (index, job.await) });
        }
        match running.join_next().await {
            Some(result) => done.extend(result.ok()),
            None => break,
        }
    }
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Bytes as an address for images.
pub fn data_uri(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine;
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_times() {
        assert!(matches("мир А", &["Привет", "Мир a а"]) && !matches("мир нет", &["Мир"]) && matches(" ", &[]));
        assert_eq!(moment("нет"), "");
        assert!(moment("2026-06-10T12:00:00Z").contains("2026"));
        assert_eq!(String::from(Fault::titled("A", "b")), "A: b");
        assert_eq!(data_uri("image/png", b"abc"), "data:image/png;base64,YWJj");
    }

    #[test]
    fn a_failed_status_becomes_a_sentence() {
        for status in [302, 401, 403, 404, 418, 429, 503] {
            assert!(refused(status, "The API").message.starts_with("The API"), "{status}");
        }
    }

    #[test]
    fn a_form_keeps_what_was_typed() {
        let screen = json!({"values": {"a": "typed"}});
        let options = json!({"options": [["x", "X"]], "placeholder": "p"});
        assert_eq!(field("TextField", "a", "A", &screen, "d", options.clone())["props"]["defaultValue"], "typed");
        let node = field("Dropdown", "b", "B", &screen, "x", options);
        assert_eq!((&node["props"]["defaultValue"], &node["children"][0]["props"]["title"]), (&json!("x"), &json!("X")));
    }
}
