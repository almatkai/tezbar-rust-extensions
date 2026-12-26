//! What the extensions of this lane share: a stack of screens, forms, questions, rows and stores.
//! After the accepted `developer-tools-09` lane.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
//!
//! Fields of a screen that this file reads:
//! - `server`: the list has a search field the extension answers itself. Tezbar keeps the typed text
//!   in the field when another screen opens; its own filter would then hide the new rows.
//! - `local`: typing only filters what is already loaded.
//! - `more`: the service has another page; `App::load` gets `appending` to fetch it.
//! - `live`: the screen is loaded again at the interval of the command.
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
    /// The store whose file is damaged.
    pub store: Option<String>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, store: None }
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

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::titled(title, message) }
    }

    pub fn damaged(store: &str) -> Self {
        let message = "The file with your saved entries is damaged and was left as it is. You can put it aside under another name and start with an empty one.";
        Self { store: Some(store.into()), ..Self::titled("Saved Entries Cannot Be Read", message) }
    }

    /// What a screen keeps in `fault`.
    pub fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings, "store": self.store})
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
    /// Leave this many screens, refresh the one below and show a success message there.
    Done(usize, String, String),
    /// Answer this instead of a view.
    Reply(Value),
}

pub fn said(title: &str, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Said(title.into(), message.into()))
}

pub fn done(title: &str, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Done(1, title.into(), message.into()))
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
    fn home(&self, payload: &Value) -> Value;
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
    /// The menu beside the search field, kept on an error page so that another choice is possible.
    fn menu(&self, _screen: &Value, _view: &mut View) -> Option<Value> {
        None
    }
}

/// An object with the entries of `extra` added.
pub fn with(mut base: Value, extra: Value) -> Value {
    if let (Some(base), Value::Object(extra)) = (base.as_object_mut(), extra) {
        base.extend(extra);
    }
    base
}

/// A screen whose rows are fetched once and filtered here.
pub fn listing(kind: &str, extra: Value) -> Value {
    with(json!({"kind": kind, "server": true, "local": true}), extra)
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
    fill(app, ctx, state, false).await;
}

/// With `searching`, only the query changed: data fetched before may be used again.
async fn fill<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, searching: bool) {
    let mut screen = top(state);
    screen["searching"] = json!(searching);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page<A: App>(app: &A, screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![refresh(view)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let Some(store) = fault["store"].as_str() {
        ids.push(view.action("Put the File Aside and Start Over", "repair", store));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        let mut children = vec![ui::empty("List.EmptyView", title, message, &ids)];
        children.extend(app.menu(screen, view));
        list(children, json!({"__hasServerSearch": true, "filtering": false}))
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
        fault_page(app, &screen, &mut view)
    } else {
        app.draw(&screen, &mut view)
    };
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &page.title, page.root)
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = json!([{
        "kind": "toast",
        "style": if success { "success" } else { "failure" },
        "title": title,
        "message": message,
    }]);
    reply
}

/// A store as an object. A damaged file is reported and stays as it is.
pub async fn saved(ctx: &ExtensionContext, store: &str) -> Result<Value, Fault> {
    let value = sdk::read_store(ctx, store).await.map_err(|_| Fault::damaged(store))?;
    if value.is_object() { Ok(value) } else { Err(Fault::damaged(store)) }
}

/// Changes a store and hands back what the change returned. When the work fails, or the file is
/// damaged, nothing is written.
pub async fn change<T: Send + 'static>(ctx: &ExtensionContext, store: &str, work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static) -> Result<T, Fault> {
    // Reading first tells a damaged file from other trouble.
    saved(ctx, store).await?;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let outcome = sdk::update_store(ctx, store, move |value| {
        let _ = send.send(work(value)?);
        Ok(())
    });
    outcome.await.map_err(|error| Fault::titled("Not Saved", error))?;
    receive.recv().map_err(|error| Fault::titled("Not Saved", error.to_string()))
}

/// Renames the damaged file of a store, after a question. The next entry starts a new file.
async fn repair(ctx: &ExtensionContext, store: &str) -> Result<After, Fault> {
    if !confirm(ctx, "Put the Damaged File Aside?", "Your entries stay in the renamed file, but no longer appear here.", "Put Aside").await? {
        return Ok(After::Stay);
    }
    let folder = ctx.paths.data_dir.join(store);
    let copy = format!("damaged-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let (from, to) = (folder.join("storage.json"), folder.join(&copy));
    if to.exists() {
        return Err("Wait a second and try again.".into());
    }
    std::fs::rename(from, to).map_err(|_| Fault::titled("Not Renamed", "The file could not be renamed. Another program may be using it."))?;
    changed("Damaged File Kept", format!("It is now called {copy}"))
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
    list(children, search_props(screen, hint, hidden))
}

pub fn search_props(screen: &Value, hint: &str, hidden: bool) -> Value {
    let more = hidden || screen["more"] == true;
    json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": hint, "pagination": {"hasMore": more}})
}

/// The text of a list without rows: nothing exists, or nothing fits the query.
pub fn nothing(screen: &Value, title: &str, message: &str, ids: &[String]) -> Value {
    let query = text(screen, "query");
    if query.is_empty() {
        return ui::empty("List.EmptyView", title, message, ids);
    }
    ui::empty("List.EmptyView", "No Results", &format!("Nothing here matches “{}”.", ui::clean_line(query, 100)), ids)
}

/// A time from a service, shown in the time zone of this computer.
pub fn moment(raw: &str, format: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw.trim()).map(|at| at.with_timezone(&chrono::Local).format(format).to_string()).unwrap_or_default()
}

pub const DAY: &str = "%b %-d, %Y";
pub const MINUTE: &str = "%b %-d, %Y %H:%M";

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
            *state = json!({"stack": [app.home(payload)]});
            load(app, ctx, state).await;
        }
        "extension:refresh-session" => {
            let before = top(state);
            if before["live"] != true {
                return Ok(sdk::unchanged());
            }
            load(app, ctx, state).await;
            // One missed update is no reason to take the screen away; the next one follows.
            if top(state)["fault"].is_object() && !before["fault"].is_object() {
                put(state, before);
                return Ok(sdk::unchanged());
            }
        }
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

fn leave(state: &mut Value, levels: usize) {
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.truncate(stack.len().saturating_sub(levels).max(1));
    }
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    perform(app, ctx, verb, data, payload, state).await
}

/// Carries out an action of the screen on top, chosen by the user or caused by something they typed.
pub async fn perform<A: App>(app: &A, ctx: &ExtensionContext, verb: String, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(done) = common(ctx, &verb, &data).await {
        return Ok(done.unwrap_or_else(|error| ui::toast("That Did Not Work", &error, false)));
    }
    let after = match verb.as_str() {
        "back" => {
            leave(state, 1);
            // Something below was changed from a screen above it, or changes by itself.
            if state["stale"].take() == true || top(state)["live"] == true { After::Reload } else { After::Redraw }
        }
        "refresh" => After::Reload,
        "restart" => {
            *state = json!({"stack": [app.home(payload)]});
            After::Reload
        }
        "push" => After::Push(data),
        _ => {
            let mut screen = top(state);
            let result = if verb == "repair" {
                repair(ctx, data.as_str().unwrap_or_default()).await
            } else {
                app.act(ctx, &verb, data, payload, &mut screen).await
            };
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
        After::Reply(reply) => return Ok(reply),
        After::Redraw => None,
        After::Said(title, message) => Some((title, message)),
        After::Reload => {
            load(app, ctx, state).await;
            None
        }
        After::Changed(title, message) => {
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            Some((title, message))
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            None
        }
        After::Done(levels, title, message) => {
            leave(state, levels);
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            Some((title, message))
        }
    };
    let reply = draw(app, state);
    Ok(match said {
        Some((title, message)) => with_toast(reply, &title, &message, true),
        None => reply,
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
    request.send().await.map_err(unsure)
}

pub fn unsure(error: String) -> String {
    format!("{error} The change may still have gone through; refresh and look before trying again.")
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
        300..=399 => ("Moved", format!("{service} answers at another address (HTTP {}). Check the address.", reply.status)),
        401 => return Err(Fault::setup("Not Signed In", format!("{service} did not accept the key. Check it in the settings."))),
        403 => ("No Access", format!("{service} refused this request (HTTP 403). The key may lack a permission.")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {}). Try again later.", reply.status)),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Err(Fault::titled(title, message))
}

/// `judge`, with the reason that the service itself gives. `secrets` never appear in it.
pub fn judge_with(reply: web::Reply, service: &str, secrets: &[&str], reason: impl Fn(&Value) -> String) -> Result<Value, Fault> {
    let said = if reply.ok() { String::new() } else { reply.json().map(|body| reason(&body)).unwrap_or_default() };
    let said = redact(&ui::clean_line(&said, 400), secrets);
    judge(reply, service).map_err(|fault| if said.is_empty() { fault } else { Fault { message: format!("{service} says: {said}"), ..fault } })
}

pub fn redact(text: &str, secrets: &[&str]) -> String {
    secrets.iter().map(|secret| secret.trim()).filter(|secret| secret.len() > 3).fold(text.to_owned(), |text, secret| text.replace(secret, "•••"))
}

/// The address of the user's own server, without a slash at its end.
pub fn server(raw: &str) -> Result<String, String> {
    let wrong = "Enter the full address of the server, such as http://192.168.0.10:3000";
    let raw = raw.trim();
    let address = url::Url::parse(raw).map_err(|_| wrong)?;
    if !matches!(address.scheme(), "http" | "https") || address.host_str().is_none_or(str::is_empty) || raw.len() > 1000 {
        return Err(wrong.into());
    }
    if !address.username().is_empty() || address.password().is_some() {
        return Err("Leave the user name and password out of the address".into());
    }
    if address.query().is_some() || address.fragment().is_some() {
        return Err("Leave out everything after ? or # in the address".into());
    }
    Ok(address.as_str().trim_end_matches('/').to_owned())
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The strings of an array.
pub fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A random id for a new entry.
pub fn fresh_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "This computer gave no random numbers")?;
    Ok(hex(&bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// A character or one of the icons the app draws, in a color.
pub fn icon(source: &str, tint: &str) -> Value {
    json!({"source": source, "tintColor": tint})
}

#[derive(Default)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub actions: Vec<String>,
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

/// A cell of a grid. `content` is the address of a picture or a character.
pub fn tile(id: &str, title: &str, subtitle: &str, content: &str, actions: &[String]) -> Value {
    let title = ui::clean_line(title, 300);
    let title = if title.is_empty() { "Untitled" } else { &title };
    ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": ui::clean_line(subtitle, 300), "content": content, "actionIds": actions}), vec![])
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(String, String),
    Tags(String, Vec<String>),
    Link(String, String, String),
    Line,
}

pub fn fact(title: &str, value: impl Into<String>) -> Fact {
    Fact::Label(title.into(), value.into())
}

pub fn linked(title: &str, text: &str, url: &str) -> Fact {
    Fact::Link(title.into(), text.into(), url.into())
}

/// Empty values are left out, and so are lines with nothing on one of their sides.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let mut nodes = vec![];
    let mut line = false;
    for fact in facts {
        let node = match fact {
            Fact::Label(title, value) if !value.trim().is_empty() => ui::node(&format!("{prefix}.Label"), json!({"title": ui::clean_line(&title, 100), "text": ui::clean_line(&value, 1000)}), vec![]),
            Fact::Tags(title, tags) if !tags.is_empty() => {
                let tags = tags.into_iter().map(|text| ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&text, 200)}), vec![]));
                ui::node(&format!("{prefix}.TagList"), json!({"title": title}), tags.collect())
            }
            Fact::Link(title, text, url) => match web::safe_link(&url) {
                Some(url) => ui::node(&format!("{prefix}.Link"), json!({"title": title, "text": ui::clean_line(&text, 200), "target": url}), vec![]),
                None => continue,
            },
            Fact::Line => {
                line = !nodes.is_empty();
                continue;
            }
            _ => continue,
        };
        if std::mem::take(&mut line) {
            nodes.push(ui::node(&format!("{prefix}.Separator"), json!({}), vec![]));
        }
        nodes.push(node);
    }
    nodes
}

/// A Detail, with a panel at its side when there are facts.
pub fn detail(markdown: &str, facts: Vec<Fact>, actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 900_000), "actionIds": actions}), vec![]);
    let nodes = metadata("Detail.Metadata", facts);
    if !nodes.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Fact>) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 20_000)}), vec![]);
    let nodes = metadata(prefix, facts);
    if !nodes.is_empty() {
        panel["metadata"] = ui::node(prefix, json!({}), nodes);
    }
    item["children"] = json!([panel]);
}

/// Text of somebody else as a code block: nothing in it can end the block.
pub fn fenced(language: &str, body: &str) -> String {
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

/// Gives the last added action a shortcut.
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

/// Adds an "open in the browser" action when there is an address.
pub fn link(view: &mut View, ids: &mut Vec<String>, title: &str, url: &str) {
    if let Some(url) = web::safe_link(url) {
        ids.push(view.action(title, "open", url));
    }
}

/// A field that calls back at every change; its route keeps one id, so no change is lost.
pub fn live(view: &mut View, verb: &str) -> String {
    view.routes.insert(verb.into(), json!({"verb": verb, "data": null}));
    verb.into()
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

/// The page after a form that did its work. The app keeps what was typed when it draws the same form
/// again, so only another page between them makes it empty and nothing is sent twice.
pub fn finished_page(title: &str, body: &str, again: &str, view: &mut View, more: impl FnOnce(&mut View) -> Vec<String>) -> Page {
    let mut actions = vec![view.action(again, "restart", Value::Null)];
    actions.extend(more(view));
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body));
    Page::new(title, detail(&markdown, vec![], actions))
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// What was typed into a field, without the spaces around it.
pub fn given<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

pub fn ticked(payload: &Value, id: &str) -> bool {
    payload["formValues"][id] == true
}

/// The entry chosen in a file picker, which sends one path or a list of them.
pub fn chosen(payload: &Value, id: &str) -> String {
    let value = &payload["formValues"][id];
    value.as_str().or(value[0].as_str()).unwrap_or_default().to_owned()
}

/// Keeps what was typed, for the case that the attempt fails or the form changes.
pub fn typed(screen: &mut Value, payload: &Value) {
    if let Some(screen) = screen.as_object_mut() {
        screen.insert("values".into(), payload["formValues"].clone());
        screen.remove("errors");
    }
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    typed(screen, payload);
    if let Some(screen) = screen.as_object_mut() {
        let errors: serde_json::Map<_, _> = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect();
        screen.insert("errors".into(), errors.into());
    }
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
        assert_eq!((moment("нет", "%Y"), moment("2026-06-10T12:00:00Z", "%Y"), plural(1, "tab"), plural(0, "tab")), (String::new(), "2026".into(), "1 tab".into(), "0 tabs".into()));
    }

    #[test]
    fn addresses_of_servers_are_checked() {
        for (raw, expected) in [(" http://192.168.0.10:8181/ ", "http://192.168.0.10:8181"), ("https://a.example/plex//", "https://a.example/plex")] {
            assert_eq!(server(raw).as_deref(), Ok(expected));
        }
        for bad in ["", "192.168.0.10:8181", "ftp://a.example", "file:///srv/x", "http://u:p@a.example", "http://a.example/?key=1", "http://a.example/#x", "http://"] {
            assert!(server(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn foreign_text_stays_in_its_block() {
        assert_eq!(fenced("json", "a ``` b"), "````json\na ``` b\n````");
        assert_eq!(fenced("", ""), "```\n\n```");
    }

    #[test]
    fn panels_leave_out_what_is_empty() {
        let nodes = metadata("P", vec![Fact::Line, fact("A", "1"), Fact::Line, fact("B", " "), linked("C", "x", "javascript:1"), Fact::Tags("D".into(), vec![]), Fact::Line]);
        assert_eq!(nodes, [json!({"type": "P.Label", "props": {"title": "A", "text": "1"}, "children": []})]);
        assert_eq!(metadata("P", vec![fact("A", "1"), Fact::Line, Fact::Tags("D".into(), vec!["x".into()])]).len(), 3);
    }

    #[test]
    fn a_failed_form_keeps_its_input() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
        assert_eq!(chosen(&json!({"formValues": {"f": ["/srv/a"]}}), "f"), "/srv/a");
        assert_eq!(chosen(&json!({"formValues": {"f": null}}), "f"), "");
    }
}
