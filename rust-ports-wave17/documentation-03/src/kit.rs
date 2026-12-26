//! What the extensions share: a stack of screens, rows, forms and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` says who searches: absent for a screen without a search field, "here" for
//! the rows a screen already holds (see `visible`), "remote" when every change of the text is a
//! new request.
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use serde::{
    de::{MapAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::{json, Map, Value};
use std::{
    fmt,
    future::Future,
    marker::PhantomData,
    sync::Arc,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::{sync::Semaphore, task::JoinSet};

pub use ui::{text, View};

/// Rows drawn at first and with every "load more".
pub const ROWS: usize = 100;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// The HTTP status behind it, or 0.
    pub status: u16,
    /// Somewhere that helps: label and address.
    pub link: Option<(&'static str, &'static str)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, status: 0, link: None }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// For places that can only say one sentence.
impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        format!("{}: {}", fault.title, fault.message)
    }
}

impl Fault {
    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), ..Self::from(message.into()) }
    }

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::titled(title, message) }
    }

    pub fn link(mut self, label: &'static str, url: &'static str) -> Self {
        self.link = Some((label, url));
        self
    }

    fn json(&self) -> Value {
        let link = self.link.map(|(label, url)| json!([label, url]));
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": link})
    }
}

/// What to do after an action. The text is a success message.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Fetch again, then say it.
    Changed(String),
    /// Leave this screen, fetch the one below again, then say it.
    Done(String),
    /// The command has done its work: go back to the start of Tezbar.
    Left(String),
    /// Open another screen.
    Push(Value),
}

pub trait App: Sync {
    fn home(&self, command: &str, payload: &Value) -> Value;
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page; with
    /// `screen["afresh"]` set, the user asked for the newest data.
    fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The title and the root node.
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    /// Everything that is not a link, a copy or another screen.
    fn act(
        &self,
        _ctx: &ExtensionContext,
        _verb: &str,
        _data: Value,
        _payload: &Value,
        _screen: &mut Value,
    ) -> impl Future<Output = Result<After, Fault>> + Send {
        async { Ok(After::Redraw) }
    }
    /// The menu beside the search field. It also stays when the screen could not be loaded.
    fn menu(&self, _screen: &Value, _view: &mut View) -> Option<Value> {
        None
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

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    let mut screen = top(state);
    screen["appending"] = json!(false);
    screen["fault"] = match app.load(ctx, payload, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    screen["afresh"] = Value::Null;
    put(state, screen);
}

fn fault_page(screen: &Value, has_menu: bool, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    let mut ids = vec![refresh(view)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["search"].is_string() {
        // Keep the search field, so the user can also change the query.
        list(vec![nothing(title, message, &ids)], props(screen, "Search", false))
    } else if has_menu {
        list(vec![nothing(title, message, &ids)], json!({}))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    (title.into(), root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let menu = app.menu(&screen, &mut view);
    let (title, mut root) = if screen["fault"].is_object() { fault_page(&screen, menu.is_some(), &mut view) } else { app.draw(&screen, &mut view) };
    if let (Some(menu), Some(props)) = (menu, root["props"].as_object_mut()) {
        props.insert("searchBarAccessory".into(), menu);
    }
    if depth > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &ui::clean_line(&title, 200), root)
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"stack": [app.home(command, payload)]});
            load(app, ctx, payload, state).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if !screen["search"].is_string() {
                return Ok(sdk::unchanged());
            }
            let remote = screen["search"] == "remote";
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 500));
            screen["shown"] = json!(ROWS);
            put(state, screen);
            if remote {
                // The next letter cancels this call, so a word typed at once is one request.
                tokio::time::sleep(Duration::from_millis(280)).await;
                load(app, ctx, payload, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["fault"].is_object() {
                return Ok(sdk::unchanged());
            }
            screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
            if screen["more"] == true {
                screen["appending"] = json!(true);
                if let Err(fault) = app.load(ctx, payload, &mut screen).await {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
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
        "settings" => return open_settings(ctx).await,
        "back" => {
            pop(state);
            // Something below was changed from a screen above it. This holds down to the first one.
            let stale = state["stale"] == true;
            if state["stack"].as_array().is_none_or(|stack| stack.len() < 2) {
                state["stale"] = Value::Null;
            }
            if stale { After::Reload } else { After::Redraw }
        }
        "refresh" => {
            let mut screen = top(state);
            screen["afresh"] = json!(true);
            put(state, screen);
            After::Reload
        }
        "push" => After::Push(data),
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, &verb, data, payload, &mut screen).await;
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false)),
            }
        }
    };
    let said = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => String::new(),
        After::Reload => {
            load(app, ctx, payload, state).await;
            String::new()
        }
        After::Changed(said) => {
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            said
        }
        After::Done(said) => {
            pop(state);
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            said
        }
        After::Left(said) => {
            // The work is done; a window that stays open is no reason to report a failure.
            if ctx.pop_to_root(true).await.is_ok() {
                return Ok(sdk::no_view(&said));
            }
            said
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, payload, state).await;
            String::new()
        }
    };
    let reply = draw(app, state);
    Ok(if said.is_empty() { reply } else { with_toast(reply, &said, "", true) })
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// Asks before something that others see or that cannot be undone. The command needs a time limit
/// of three minutes.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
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

/// Reads public JSON.
pub async fn fetch(url: &str, service: &str) -> Result<Value, Fault> {
    judge(&read(|| web::Request::get(url).follow()).await?, service)
}

/// What a bad status means in words. `service` starts the sentences.
pub fn refused(status: u16, service: &str) -> Fault {
    let (title, message) = match status {
        401 => ("Not Signed In", format!("{service} did not accept the key or the sign-in.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {status}). Try again later.")),
        _ => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Fault { status, ..Fault::titled(title, message) }
}

/// The JSON of a good answer, or what went wrong.
pub fn judge(reply: &web::Reply, service: &str) -> Result<Value, Fault> {
    if !reply.ok() {
        return Err(refused(reply.status, service));
    }
    reply.json().map_err(|_| unreadable(service))
}

pub fn unreadable(service: &str) -> Fault {
    Fault::titled("Unreadable Answer", format!("{service} sent something this extension cannot read. Try again later."))
}

/// The list in `value`, or a fault.
pub fn rows(value: &Value, service: &str) -> Result<Vec<Value>, Fault> {
    value.as_array().cloned().ok_or_else(|| unreadable(service))
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// A setting on one line, or `None` when it is empty.
pub fn setting<'a>(preferences: &'a Value, name: &str) -> Option<&'a str> {
    let value = text(preferences, name).trim();
    (!value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)).then_some(value)
}

/// A key or a client id that is safe to send in a header.
pub fn printable(value: &str) -> bool {
    !value.is_empty() && value.len() <= 2000 && value.bytes().all(|b| b.is_ascii_graphic())
}

/// Random numbers of the system.
pub fn random_bytes(count: usize) -> Result<Vec<u8>, String> {
    let mut raw = vec![0u8; count];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    Ok(raw)
}

pub fn random_hex(bytes: usize) -> Result<String, String> {
    Ok(random_bytes(bytes)?.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Any JSON scalar as one line of text; also for ids, which may be numbers or strings.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 1000),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS)
}

/// Whether every word of the query is in the text.
pub fn matches(query: &str, hay: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

/// The rows of a screen that searches "here": those with every word of the query in the text that
/// `words` gives, as many as the user scrolled to, and whether there are more.
pub fn visible<'a>(screen: &Value, rows: &'a [Value], words: impl Fn(&Value) -> String) -> (Vec<&'a Value>, bool) {
    let query = text(screen, "query");
    let mut found: Vec<&Value> = rows.iter().filter(|row| query.is_empty() || matches(query, &words(row))).take(shown(screen).saturating_add(1)).collect();
    let more = found.len() > shown(screen);
    found.truncate(shown(screen));
    (found, more)
}

/// Rows under headlines. Rows with the same headline become one section, at its first place.
pub fn sections(rows: Vec<(String, Value)>) -> Vec<Value> {
    let mut groups: Vec<(String, Vec<Value>)> = vec![];
    for (headline, row) in rows {
        match groups.iter_mut().find(|(known, _)| *known == headline) {
            Some((_, group)) => group.push(row),
            None => groups.push((headline, vec![row])),
        }
    }
    groups.into_iter().map(|(headline, rows)| ui::section(&headline, rows)).collect()
}

/// The properties of a List that searches itself.
pub fn props(screen: &Value, placeholder: &str, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"),
        "searchBarPlaceholder": placeholder, "pagination": {"hasMore": more},
    })
}

/// Adds one property to those of `props`.
pub fn also(mut props: Value, name: &str, value: impl Into<Value>) -> Value {
    if let Some(props) = props.as_object_mut() {
        props.insert(name.into(), value.into());
    }
    props
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// What a List shows when it has no rows.
pub fn nothing(title: &str, message: &str, actions: &[String]) -> Value {
    ui::empty("List.EmptyView", title, message, actions)
}

/// The app draws only some of the built-in icons; the others are characters here.
pub fn icon(name: &str, tint: &str) -> Value {
    json!({"source": if name.is_ascii() { format!("raycast-{name}") } else { name.to_owned() }, "tintColor": tint})
}

#[derive(Default)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    /// Short texts at the end of the row. Empty ones are left out.
    pub extras: Vec<String>,
    pub actions: Vec<String>,
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 400);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let extras: Vec<Value> = self.extras.iter().filter(|text| !text.trim().is_empty()).map(|text| json!({"text": ui::clean_line(text, 300)})).collect();
        let props = json!({
            "id": self.id, "title": title, "subtitle": ui::clean_line(self.subtitle, 400), "icon": self.icon,
            "accessories": extras, "actionIds": self.actions,
        });
        ui::node("List.Item", props, vec![])
    }
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    /// Texts, each with a colour or an empty string.
    Tags(&'static str, Vec<(String, &'static str)>),
    /// Title, text and address.
    Link(&'static str, String, String),
    Line,
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let node = |fact| match fact {
        Fact::Label(title, value) if !value.trim().is_empty() => {
            Some(ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]))
        }
        Fact::Tags(title, tags) if !tags.is_empty() => {
            let tag = |(text, colour): (String, &str)| {
                let colour = if colour.is_empty() { Value::Null } else { json!(colour) };
                ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&text, 200), "color": colour}), vec![])
            };
            Some(ui::node(&format!("{prefix}.TagList"), json!({"title": title}), tags.into_iter().map(tag).collect()))
        }
        Fact::Link(title, text, url) => {
            let url = web::safe_link(&url)?;
            Some(ui::node(&format!("{prefix}.Link"), json!({"title": title, "text": ui::clean_line(&text, 300), "target": url}), vec![]))
        }
        Fact::Line => Some(ui::node(&format!("{prefix}.Separator"), json!({}), vec![])),
        _ => None,
    };
    facts.into_iter().filter_map(node).collect()
}

/// A Detail, with a panel at its side when there are facts.
pub fn detail(markdown: &str, facts: Vec<Fact>, actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 1_000_000), "actionIds": actions}), vec![]);
    let nodes = metadata("Detail.Metadata", facts);
    if !nodes.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Fact>) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 15_000)}), vec![]);
    let nodes = metadata(prefix, facts);
    if !nodes.is_empty() {
        panel["metadata"] = ui::node(prefix, json!({}), nodes);
    }
    item["children"] = json!([panel]);
}

/// Text from outside in a code block that the text itself cannot end.
pub fn code_block(language: &str, body: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in body.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{}\n{fence}\n", ui::bounded(body, 900_000).trim_end())
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    shortcut(view, &["cmd"], "r");
    id
}

/// The shortcut of the action added last.
pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn open(view: &mut View, title: &str, url: &str) -> String {
    view.action(title, "open", url)
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// The callback of a field. It keeps its name, so a change made before the next view is not lost.
pub fn live(view: &mut View, name: &str, verb: &str, data: Value) -> String {
    view.routes.insert(name.into(), json!({"verb": verb, "data": data}));
    name.into()
}

/// The menu beside the search field, made of (value, title) pairs. A choice arrives as the verb
/// "choose" with `formValues.value`.
pub fn choices(view: &mut View, tooltip: &str, chosen: &str, options: Vec<(String, String)>) -> Value {
    let options = options.into_iter().map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    let id = view.callback("choose", Value::Null);
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": chosen, "actionId": id}), options.collect())
}

/// The value chosen in the menu.
pub fn chosen(payload: &Value) -> String {
    show(&payload["formValues"]["value"])
}

/// A form field. A value typed before a failed attempt and its error come back from `screen`.
/// `extra` holds more properties; `options` in it are (value, title) pairs.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: Value, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let mut props = Map::new();
    props.insert("id".into(), json!(id));
    props.insert("title".into(), json!(title));
    props.insert("defaultValue".into(), if typed.is_null() { default } else { typed.clone() });
    if let Some(error) = screen["errors"][id].as_str() {
        props.insert("error".into(), json!(error));
    }
    let mut children = vec![];
    for (name, value) in extra.as_object().into_iter().flatten() {
        if name == "options" {
            let item = format!("Form.{kind}.Item");
            children = array(value).iter().map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![])).collect();
        } else {
            props.insert(name.clone(), value.clone());
        }
    }
    ui::node(&format!("Form.{kind}"), Value::Object(props), children)
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect::<Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

/// Keeps what was typed when a service refused it.
pub fn keep_typed(screen: &mut Value, payload: &Value) {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = Value::Null;
}

/// One line that was typed into a form.
pub fn typed(payload: &Value, name: &str) -> String {
    ui::clean_line(text(&payload["formValues"], name), 2000)
}

/// Longer text that was typed into a form, with its line breaks.
pub fn typed_text(payload: &Value, name: &str) -> String {
    ui::bounded(&text(&payload["formValues"], name).replace("\r\n", "\n"), 500_000).trim().to_owned()
}

/// Whether a checkbox is ticked.
pub fn ticked(payload: &Value, name: &str) -> bool {
    payload["formValues"][name] == true
}

/// The moment of an RFC 3339 text in the user's own time.
pub fn moment(value: &Value) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(value.as_str()?.trim()).ok().map(|at| at.with_timezone(&Local))
}

/// A moment as "2026-12-24 18:30", or nothing.
pub fn when(value: &Value) -> String {
    moment(value).map(|at| at.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// A day that was typed or picked.
pub fn day(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    let moment = DateTime::parse_from_rfc3339(raw).map(|at| at.with_timezone(&Local).date_naive());
    moment.ok().or_else(|| NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok())
}

/// A day and a time of this computer that were typed or picked.
pub fn clock(raw: &str) -> Option<DateTime<Local>> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.with_timezone(&Local));
    }
    let formats = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"];
    let at = formats.iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())?;
    at.and_local_timezone(Local).earliest()
}

/// Runs a few requests at a time and gives the answers in the order of the jobs. A job that was
/// interrupted has no answer.
pub async fn gather<T: Send + 'static>(jobs: Vec<impl Future<Output = T> + Send + 'static>) -> Vec<Option<T>> {
    let gate = Arc::new(Semaphore::new(6));
    let mut answers: Vec<Option<T>> = jobs.iter().map(|_| None).collect();
    let mut running = JoinSet::new();
    for (at, job) in jobs.into_iter().enumerate() {
        let gate = gate.clone();
        running.spawn(async move {
            let _turn = gate.acquire_owned().await;
            (at, job.await)
        });
    }
    while let Some(done) = running.join_next().await {
        if let Ok((at, answer)) = done {
            answers[at] = Some(answer);
        }
    }
    answers
}

/// The entries of a JSON object in the order in which they were written.
pub struct Pairs<T>(pub Vec<(String, T)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Pairs<T> {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        struct Reader<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Reader<T> {
            type Value = Pairs<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut pairs = vec![];
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Pairs(pairs))
            }
        }
        source.deserialize_map(Reader(PhantomData))
    }
}

/// One entry of the extension's private file; nothing when the file cannot be read.
pub async fn saved(ctx: &ExtensionContext, entry: &str) -> Value {
    sdk::read_store(ctx, "saved").await.map(|store| store[entry].clone()).unwrap_or_default()
}

/// Replaces one entry of the private file. `null` removes it.
pub async fn save(ctx: &ExtensionContext, entry: &'static str, value: Value) -> Result<(), Fault> {
    let edit = move |store: &mut Value| {
        let store = store.as_object_mut().ok_or("The saved file is damaged")?;
        if value.is_null() {
            store.remove(entry);
        } else {
            store.insert(entry.into(), value);
        }
        Ok(())
    };
    sdk::update_store(ctx, "saved", edit).await?;
    Ok(())
}

/// Blocking work, away from the thread that answers the app.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work was interrupted".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(&reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(&reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
        // Nothing can be nested so deeply that reading it ends the program.
        assert!(judge(&reply(200, &"[".repeat(200_000)), "It").is_err());
        assert!(rows(&json!({"a": 1}), "It").is_err() && rows(&Value::Null, "It").is_err());
        assert_eq!(rows(&json!([1]), "It"), Ok(vec![json!(1)]));
    }

    #[test]
    fn rows_are_narrowed_and_paged() {
        let rows: Vec<Value> = (0..250).map(|n| json!(format!("Привет 👋 {n}"))).collect();
        let seen = |screen: Value| {
            let (found, more) = visible(&screen, &rows, show);
            (found.len(), more)
        };
        assert_eq!(seen(json!({})), (100, true));
        assert_eq!(seen(json!({"shown": u64::MAX})), (250, false));
        assert_eq!(seen(json!({"query": "249 ПРИВЕТ"})), (1, false));
        assert_eq!(seen(json!({"query": "нет"})), (0, false));
    }

    #[test]
    fn rows_with_one_headline_stay_together() {
        let made = sections(vec![("B".into(), json!(1)), ("A".into(), json!(2)), ("B".into(), json!(3))]);
        assert_eq!(made, [ui::section("B", vec![json!(1), json!(3)]), ui::section("A", vec![json!(2)])]);
    }

    #[test]
    fn code_cannot_leave_its_block() {
        assert_eq!(code_block("diff", "a\n"), "```diff\na\n```\n");
        assert_eq!(code_block("", "```\n# x"), "````\n```\n# x\n````\n");
    }

    #[test]
    fn settings_and_addresses() {
        let preferences = json!({"a": " x ", "b": "", "e": "a\nb"});
        assert_eq!([setting(&preferences, "a"), setting(&preferences, "b"), setting(&preferences, "e"), setting(&preferences, "f")], [Some("x"), None, None, None]);
        assert!(printable("abc-1") && !printable("a b") && !printable("ключ") && !printable(""));
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
    }

    #[test]
    fn a_failed_form_keeps_its_input() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn empty_facts_are_left_out() {
        let page = detail("x", vec![Fact::Label("A", " ".into()), Fact::Link("L", "open".into(), "javascript:1".into())], vec![]);
        assert!(page["metadata"].is_null());
        let page = detail("x", vec![Fact::Label("A", "1".into()), Fact::Line, Fact::Tags("T", vec![("t".into(), "")])], vec![]);
        assert_eq!(page["metadata"]["children"].as_array().map(Vec::len), Some(3));
        assert!(when(&json!("2026-01-01T00:00:00Z")).len() == 16 && when(&json!("soon")).is_empty() && when(&Value::Null).is_empty());
    }
}
