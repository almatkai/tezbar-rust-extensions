//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
//!
//! Fields of a screen that this file reads:
//! - `server`: the list has a search field the extension answers itself.
//! - `local`: typing only filters what is already loaded.
//! - `more`: there is another page; `App::load` gets `appending` to fetch it.
//! - `live`: work in the background asks for this screen to be loaded again.
//! - `shared`: one object that all screens of a session see and may change.
use serde_json::{json, Value};
use std::{future::Future, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

pub const ROWS: usize = 100;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// Where to get what is missing: label and address.
    pub link: Option<(String, String)>,
    /// A screen that helps: label and screen.
    pub screen: Option<Box<(String, Value)>>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, link: None, screen: None }
    }
}

impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        format!("{}: {}", fault.title, fault.message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), ..Self::from(message.into()) }
    }

    pub fn setup(title: &str, message: impl Into<String>, link: (&str, &str)) -> Self {
        Self { settings: true, link: Some((link.0.into(), link.1.into())), ..Self::titled(title, message) }
    }

    pub fn with_screen(mut self, label: &str, screen: Value) -> Self {
        self.screen = Some(Box::new((label.into(), screen)));
        self
    }

    fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": self.link, "screen": self.screen})
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String, String),
    /// Fetch again and show a success message.
    Changed(String, String),
    Push(Value),
    /// Show this screen in place of the current one.
    Swap(Value),
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String, String),
    /// Show this screen in place of the current one, with a success message.
    Next(Value, String, String),
}

pub fn said(title: impl Into<String>, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Said(title.into(), message.into()))
}

pub fn done(title: &str, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Done(title.into(), message.into()))
}

pub fn changed(title: &str, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Changed(title.into(), message.into()))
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
    /// Fetches what `screen` shows. `screen["searching"]` is true when only the query changed,
    /// `screen["appending"]` when the next page is wanted.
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

/// A screen made of `extra`.
pub fn screen(kind: &str, extra: Value) -> Value {
    let mut screen = serde_json::Map::from_iter([("kind".to_owned(), json!(kind))]);
    if let Value::Object(extra) = extra {
        screen.extend(extra);
    }
    screen.into()
}

/// A screen whose rows are fetched once and filtered here.
pub fn listing(kind: &str, extra: Value) -> Value {
    let mut screen = screen(kind, extra);
    (screen["server"], screen["local"]) = (json!(true), json!(true));
    screen
}

fn top(state: &Value) -> Value {
    let mut screen = state["stack"].as_array().and_then(|s| s.last()).filter(|s| s.is_object()).cloned().unwrap_or(json!({}));
    screen["shared"] = if state["shared"].is_object() { state["shared"].clone() } else { json!({}) };
    screen
}

fn put(state: &mut Value, mut screen: Value) {
    if let Some(shared) = screen.as_object_mut().and_then(|s| s.remove("shared")) {
        state["shared"] = shared;
    }
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

/// The screens below may show what was just changed: each is fetched again when it comes back.
fn outdate(state: &mut Value) {
    if let Some((_, below)) = state["stack"].as_array_mut().and_then(|stack| stack.split_last_mut()) {
        for screen in below {
            screen["stale"] = json!(true);
        }
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    fill(app, ctx, state, false).await;
}

/// With `searching`, only the query changed: data fetched before may be used again.
async fn fill<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, searching: bool) {
    let mut screen = top(state);
    (screen["searching"], screen["stale"]) = (json!(searching), json!(false));
    let result = app.load(ctx, &mut screen).await;
    screen["fault"] = match result {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if let Some(label) = fault["screen"][0].as_str() {
        ids.push(view.action(label, "push", fault["screen"][1].clone()));
    }
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query")}))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page: Page = if screen["fault"].is_object() {
        fault_page(&screen, &mut view)
    } else {
        app.draw(&screen, &mut view)
    };
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &page.title, page.root)
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = json!([{
        "kind": "toast",
        "style": if success { "success" } else { "failure" },
        "title": title,
        "message": message,
    }]);
    reply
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

/// What a store holds. An unreadable store counts as empty: it keeps only conveniences.
pub async fn recall(ctx: &ExtensionContext, store: &str) -> Value {
    sdk::read_store(ctx, store).await.unwrap_or(json!({}))
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// Whether every word of the query is in the text.
pub fn matches(query: &str, hay: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

/// The rows that fit what was typed, as many as the user has scrolled to, and whether some are left.
pub fn window<T>(screen: &Value, all: impl Iterator<Item = T>, words: impl Fn(&T) -> String) -> (Vec<T>, bool) {
    let query = text(screen, "query");
    let mut found = all.filter(|row| query.is_empty() || matches(query, &words(row)));
    let rows: Vec<T> = found.by_ref().take(shown(screen)).collect();
    let hidden = found.next().is_some();
    (rows, hidden)
}

fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS)
}

/// A list with its own search. `hidden` says that more matching rows can be drawn.
pub fn searchable(screen: &Value, hint: &str, hidden: bool, children: Vec<Value>) -> Value {
    let more = hidden || screen["more"] == true;
    list(
        children,
        json!({
            "__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": hint,
            "searchText": text(screen, "query"), "pagination": {"hasMore": more},
        }),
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

pub fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["stack"] = json!([app.home()]);
            load(app, ctx, state).await;
        }
        "extension:refresh-session" if top(state)["live"] != true => return Ok(sdk::unchanged()),
        "extension:refresh-session" => load(app, ctx, state).await,
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["shown"] = json!(ROWS);
            let local = screen["local"] == true;
            put(state, screen);
            if !local {
                fill(app, ctx, state, true).await;
            }
        }
        "extension:load-more" => return more(app, ctx, state).await,
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

async fn more<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let mut screen = top(state);
    if screen["fault"].is_object() || screen["server"] != true {
        return Ok(sdk::unchanged());
    }
    screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
    let mut result = Ok(());
    if screen["more"] == true {
        (screen["appending"], screen["searching"]) = (json!(true), json!(false));
        result = app.load(ctx, &mut screen).await;
        screen["appending"] = json!(false);
    }
    put(state, screen);
    let reply = draw(app, state);
    Ok(match result {
        Ok(()) => reply,
        Err(fault) => with_toast(reply, "Could Not Load More", &fault.message, false),
    })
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
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            if top(state)["stale"] == true { After::Reload } else { After::Redraw }
        }
        "refresh" => After::Reload,
        "push" => After::Push(data),
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, &verb, data, payload, &mut screen).await;
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
            }
        }
    };
    let said = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => None,
        After::Said(title, message) => Some((title, message)),
        After::Reload => {
            load(app, ctx, state).await;
            None
        }
        After::Changed(title, message) => {
            load(app, ctx, state).await;
            outdate(state);
            Some((title, message))
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            None
        }
        After::Swap(screen) => {
            replace(app, ctx, state, screen).await;
            None
        }
        After::Next(screen, title, message) => {
            replace(app, ctx, state, screen).await;
            outdate(state);
            Some((title, message))
        }
        After::Done(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            load(app, ctx, state).await;
            outdate(state);
            Some((title, message))
        }
    };
    let reply = draw(app, state);
    Ok(match said {
        Some((title, message)) => with_toast(reply, &title, &message, true),
        None => reply,
    })
}

async fn replace<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
    load(app, ctx, state).await;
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

/// A read. Rate limits and server trouble are waited out twice; use it for reads only.
pub async fn read(request: impl Fn() -> web::Request) -> Result<web::Reply, String> {
    let mut wait = if cfg!(feature = "fixture-network") { 20 } else { 500 };
    let began = Instant::now();
    for _ in 0..2 {
        let reply = request().send().await?;
        // A slow failure is not repeated: the command itself has a time limit.
        if !matches!(reply.status, 429 | 502 | 503 | 504) || began.elapsed() > Duration::from_secs(4) {
            return Ok(reply);
        }
        let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
        if asked.is_some_and(|seconds| seconds > 3) {
            return Ok(reply);
        }
        tokio::time::sleep(Duration::from_millis(asked.map_or(wait, |s| (s * 1000).max(wait)))).await;
        wait *= 3;
    }
    request().send().await
}

/// A change. It is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request) -> Result<web::Reply, String> {
    request.send().await.map_err(|error| {
        format!("{error} The change may still have gone through; refresh and look before trying again.")
    })
}

/// The JSON of a good answer (null when it has no content), or what went wrong in words.
/// `service` starts the sentences.
pub fn judge(reply: web::Reply, service: &str) -> Result<Value, Fault> {
    let (title, message) = match reply.status {
        200..=299 if reply.body.iter().all(u8::is_ascii_whitespace) => return Ok(Value::Null),
        200..=299 => {
            return reply.json().map_err(|_| {
                Fault::titled("Unreadable Answer", format!("{service} sent something that is not valid JSON. Try again later."))
            });
        }
        401 => ("Not Signed In", format!("{service} did not accept the sign-in or key.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {}). Try again later.", reply.status)),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Err(Fault::titled(title, message))
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The strings of an array.
pub fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// A position that came back from a view.
pub fn index(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|n| usize::try_from(n).ok())
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// The app draws a short text of special characters as the icon itself.
pub fn icon(glyph: &str, tint: &str) -> Value {
    json!({"source": glyph, "tintColor": tint})
}

pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub actions: Vec<String>,
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self { id: "", title: "", subtitle: "", icon: Value::Null, accessories: vec![], actions: vec![] }
    }
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 300);
        let mut item = ui::list_item(
            self.id,
            if title.is_empty() { "Untitled" } else { &title },
            &ui::clean_line(self.subtitle, 300),
            None,
            self.actions,
        );
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let shown: Vec<Value> = self
            .accessories
            .into_iter()
            .filter(|a| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty()))
            .collect();
        item["props"]["accessories"] = Value::Array(shown);
        item
    }
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

pub fn detail(markdown: &str, actions: Vec<String>) -> Value {
    ui::node("Detail", json!({"markdown": ui::bounded(markdown, 1_700_000), "actionIds": actions}), vec![])
}

const SIDE: &str = "List.Item.Detail.Metadata";

/// A line of the side panel: a name and its value.
pub fn fact(title: &str, value: &str, limit: usize) -> Value {
    ui::node(&format!("{SIDE}.Label"), json!({"title": ui::clean_line(title, 200), "text": ui::clean_line(value, limit)}), vec![])
}

/// A line of the side panel whose value opens in the browser.
pub fn fact_link(title: &str, label: &str, url: &str) -> Value {
    ui::node(&format!("{SIDE}.Link"), json!({"title": ui::clean_line(title, 200), "text": ui::clean_line(label, 200), "target": url}), vec![])
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Value>) {
    let mut panel = ui::node("List.Item.Detail", if markdown.is_empty() { json!({}) } else { json!({"markdown": markdown}) }, vec![]);
    panel["metadata"] = ui::node(SIDE, json!({}), facts);
    item["children"] = json!([panel]);
}

/// Text of somebody else as a code block: nothing in it can end the block.
pub fn fenced(body: &str, language: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{body}\n{fence}")
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn key(view: &mut View, key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": ["cmd"], "key": key});
    }
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    key(view, "r");
    id
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A form field. A value typed before a failed attempt and its error come back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: Value, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let mut props = json!({"id": id, "title": title, "defaultValue": if typed.is_null() { default } else { typed.clone() }});
    if let Some(error) = screen["errors"][id].as_str() {
        props["error"] = json!(error);
    }
    let mut children = vec![];
    for (name, value) in extra.as_object().into_iter().flatten() {
        if name == "options" {
            let item = format!("Form.{kind}.Item");
            children = array(value)
                .iter()
                .map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![]))
                .collect();
        } else {
            props[name] = value.clone();
        }
    }
    ui::node(&format!("Form.{kind}"), props, children)
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// What was typed into a field, without the spaces around it.
pub fn given<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

/// The entries chosen in a tag picker.
pub fn chosen(payload: &Value, id: &str) -> Vec<String> {
    match &payload["formValues"][id] {
        Value::String(one) if !one.is_empty() => vec![one.clone()],
        many => strings(many),
    }
}

/// Keeps what was typed, except secrets, for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !["secret", "password"].iter().any(|part| name.to_lowercase().contains(part)));
    }
    screen["values"] = values;
    screen["errors"] = Value::Null;
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(String, String)]) -> Fault {
    typed(screen, payload);
    screen["errors"] = errors.iter().map(|(field, error)| (field.clone(), json!(error))).collect::<serde_json::Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_filters_first_and_then_cuts() {
        let rows = ["Мир 1", "нет", "мир 2", "МИР 3"];
        let of = |screen: Value| window(&screen, rows.iter(), |row| (**row).to_owned());
        assert_eq!(of(json!({"query": "мир", "shown": 2})), (vec![&"Мир 1", &"мир 2"], true));
        assert_eq!(of(json!({"query": "мир 3"})), (vec![&"МИР 3"], false));
        assert_eq!(of(json!({})).0.len(), 4);
        assert!(matches("мир А", "Привет\nМир a а") && !matches("мир нет", "Мир") && matches(" ", ""));
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        assert_eq!(judge(reply(204, " "), "It").unwrap(), Value::Null);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
        assert_eq!(String::from(Fault::titled("A", "b")), "A: b");
        assert_eq!((plural(1, "row"), plural(0, "row")), ("1 row".into(), "0 rows".into()));
    }

    #[test]
    fn foreign_text_stays_in_its_block() {
        assert_eq!(fenced("a ``` b", "diff"), "````diff\na ``` b\n````");
        assert_eq!(fenced("", ""), "```\n\n```");
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"name": "x", "url_secret": "s3"}}), &[("name".into(), "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "name", "Name", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "name", "title": "Name", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn a_change_outdates_every_screen_below() {
        let mut state = json!({"stack": [{"kind": "a"}, {"kind": "b"}, {"kind": "c"}]});
        outdate(&mut state);
        assert_eq!(state["stack"], json!([{"kind": "a", "stale": true}, {"kind": "b", "stale": true}, {"kind": "c"}]));
        outdate(&mut json!({}));
    }

    #[test]
    fn all_screens_see_the_shared_object() {
        let mut state = json!({"stack": [{"kind": "a"}]});
        let mut screen = top(&state);
        screen["shared"]["n"] = json!(1);
        put(&mut state, screen);
        assert_eq!(state, json!({"stack": [{"kind": "a"}], "shared": {"n": 1}}));
        assert_eq!(top(&state)["shared"]["n"], 1);
    }
}
