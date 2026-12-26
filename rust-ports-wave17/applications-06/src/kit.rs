//! What the extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
//! Screens never hold a key or a password.
use crate::job;
use serde_json::{json, Map, Value};
use std::{
    future::Future,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// The longest text that is read from the selection, the clipboard or a form.
pub const MAX_TEXT: usize = 200_000;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false }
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
        Self { title: title.into(), ..Self::from(message.into()) }
    }

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::titled(title, message) }
    }

    fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings})
    }
}

/// One call of the app.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub ctx: &'a ExtensionContext,
    pub payload: &'a Value,
}

impl<'a> Call<'a> {
    pub fn preferences(&self) -> &'a Value {
        &self.payload["preferences"]
    }

    pub fn session(&self) -> &'a str {
        text(self.payload, "sessionId")
    }

    /// What the user entered in a form field. Spaces are kept.
    pub fn field(&self, name: &str) -> &'a str {
        text(&self.payload["formValues"], name)
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String),
    /// Redraw and say that something is not as it should be.
    Warned(String),
    /// Show a short message and leave the page as it is.
    Hud(&'static str),
    /// Fetch again and show a success message.
    Changed(String),
    Push(Value),
    /// Push, and show a success message there.
    Opened(Value, String),
    /// Leave this screen, hand these values to the one below and load it.
    Return(Value),
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String),
    /// The work is done: close the command.
    Left(String),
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
    fn home(&self, call: Call) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, call: Call<'_>, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The search text of a screen with `server` has changed.
    fn search(&self, call: Call<'_>, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        self.load(call, screen)
    }
    /// The app asked for an update.
    fn tick(&self, _call: Call<'_>, _screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send {
        async { Ok(After::Stay) }
    }
    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page;
    fn act(&self, call: Call<'_>, verb: &str, data: Value, screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send;
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).filter(|s| s.is_object()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

async fn load<A: App>(app: &A, call: Call<'_>, state: &mut Value) {
    let mut screen = top(state);
    screen["fault"] = match app.load(call, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

/// The properties of a list that searches by itself.
pub fn searching(query: &str, placeholder: &str) -> Value {
    json!({"__hasServerSearch": true, "filtering": false, "searchText": query, "searchBarPlaceholder": placeholder})
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], searching(text(screen, "query"), ""))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

fn draw<A: App>(app: &A, call: Call, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(call, &screen, &mut view) };
    if depth > 1 {
        let back = view.callback("back", Value::Null);
        if let Some(props) = page.root["props"].as_object_mut() {
            props.insert("backActionId".into(), json!(back));
        }
    }
    view.finish(state, &page.title, page.root)
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

/// Changes a store and hands back what the change returned.
pub async fn change<T: Send + 'static>(
    ctx: &ExtensionContext,
    store: &str,
    work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    sdk::update_store(ctx, store, move |value| {
        let done = work(value)?;
        send.send(done).map_err(|error| error.to_string())
    })
    .await?;
    receive.recv().map_err(|error| error.to_string())
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
}

pub async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

fn given(reply: &Value) -> Result<String, String> {
    let text = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default();
    if text.len() > MAX_TEXT {
        return Err("This text is too long. Use a shorter part of it.".into());
    }
    Ok(text.to_owned())
}

/// The text on the clipboard, or nothing.
pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    given(&ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| "Tezbar could not read the clipboard")?)
}

/// The text that is selected in the app in front, or nothing.
pub async fn selection(ctx: &ExtensionContext) -> Result<String, String> {
    // Without a selection some systems answer with an error.
    match ctx.host("host.selection.read", json!({"kind": "text"})).await {
        Ok(reply) => given(&reply),
        Err(_) => Ok(String::new()),
    }
}

pub async fn selection_or_clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let selected = selection(ctx).await?;
    if selected.trim().is_empty() { clipboard(ctx).await } else { Ok(selected) }
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let words = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, words).await,
        "copy" => copy(ctx, words).await.map(|()| ui::hud("Copied")),
        "paste" => paste(ctx, words).await.map(|()| ui::hud("Pasted")),
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let call = Call { ctx, payload };
    match op {
        "extension:run-command" => {
            job::stop(call.session());
            *state = json!({"stack": [app.home(call)]});
            load(app, call, state).await;
        }
        "extension:dispose-session" => {
            job::stop(call.session());
            return Ok(sdk::unchanged());
        }
        "extension:refresh-session" => {
            let mut screen = top(state);
            if screen["fault"].is_object() {
                return Ok(sdk::unchanged());
            }
            let result = app.tick(call, &mut screen).await;
            put(state, screen);
            return conclude(app, call, state, result).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::bounded(text(payload, "searchText"), 1000));
            let result = if screen["fault"].is_object() { app.load(call, &mut screen).await } else { app.search(call, &mut screen).await };
            screen["fault"] = result.map_or_else(|fault| fault.json(), |()| Value::Null);
            put(state, screen);
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["more"] != true || screen["fault"].is_object() {
                return Ok(sdk::unchanged());
            }
            let result = app.act(call, "more", Value::Null, &mut screen).await;
            put(state, screen);
            return conclude(app, call, state, result).await;
        }
        "extension:invoke-action" => return invoke(app, call, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, call, state))
}

fn stack(state: &mut Value) -> Option<&mut Vec<Value>> {
    state["stack"].as_array_mut()
}

async fn invoke<A: App>(app: &A, call: Call<'_>, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, call.payload) else {
        return Ok(draw(app, call, state));
    };
    if let Some(done) = common(call.ctx, &verb, &data).await {
        return done;
    }
    let result = match verb.as_str() {
        "back" => {
            if let Some(stack) = stack(state).filter(|s| s.len() > 1) {
                stack.pop();
            }
            // Something below was changed from a screen above it.
            Ok(if state["stale"].take() == true { After::Reload } else { After::Redraw })
        }
        "refresh" => Ok(After::Reload),
        "push" => Ok(After::Push(data)),
        _ => {
            let mut screen = top(state);
            let result = app.act(call, &verb, data, &mut screen).await;
            put(state, screen);
            result
        }
    };
    conclude(app, call, state, result).await
}

async fn conclude<A: App>(app: &A, call: Call<'_>, state: &mut Value, result: Result<After, Fault>) -> CoreResult {
    let after = match result {
        Ok(after) => after,
        Err(fault) => return Ok(with_toast(draw(app, call, state), &fault.title, &fault.message, false)),
    };
    Ok(match after {
        After::Stay => sdk::unchanged(),
        After::Hud(title) => ui::hud(title),
        After::Redraw => draw(app, call, state),
        After::Said(title) => with_toast(draw(app, call, state), &title, "", true),
        After::Warned(title) => with_toast(draw(app, call, state), &title, "", false),
        After::Reload => {
            load(app, call, state).await;
            draw(app, call, state)
        }
        After::Changed(title) => {
            load(app, call, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, call, state), &title, "", true)
        }
        After::Push(screen) => {
            if let Some(stack) = stack(state) {
                stack.push(screen);
            }
            load(app, call, state).await;
            draw(app, call, state)
        }
        After::Opened(screen, title) => {
            if let Some(stack) = stack(state) {
                stack.push(screen);
            }
            load(app, call, state).await;
            with_toast(draw(app, call, state), &title, "", true)
        }
        After::Return(values) => {
            if let Some(stack) = stack(state).filter(|s| s.len() > 1) {
                stack.pop();
                if let Some(below) = stack.last_mut().and_then(Value::as_object_mut) {
                    below.extend(values.as_object().cloned().unwrap_or_default());
                }
            }
            load(app, call, state).await;
            draw(app, call, state)
        }
        After::Left(title) => {
            // A window that stays open is no reason to report a failure.
            if call.ctx.pop_to_root(true).await.is_ok() {
                return Ok(sdk::no_view(&title));
            }
            with_toast(draw(app, call, state), &title, "", true)
        }
        After::Done(title) => {
            if let Some(stack) = stack(state).filter(|s| s.len() > 1) {
                stack.pop();
            }
            load(app, call, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, call, state), &title, "", true)
        }
    })
}

/// Asks before something that cannot be undone. The command needs a time limit of three minutes.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 300), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

/// A read. Rate limits and server trouble are waited out twice; use it for reads only.
pub async fn read(request: impl Fn() -> web::Request) -> Result<web::Reply, String> {
    let mut wait = if cfg!(feature = "fixture-network") { 20 } else { 1000 };
    let began = Instant::now();
    for _ in 0..2 {
        let reply = request().send().await?;
        // A slow failure is not repeated: the command itself has a time limit.
        if !matches!(reply.status, 429 | 502 | 503 | 504) || began.elapsed() > Duration::from_secs(6) {
            return Ok(reply);
        }
        let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
        if asked.is_some_and(|seconds| seconds > 4) {
            return Ok(reply);
        }
        tokio::time::sleep(Duration::from_millis(asked.map_or(wait, |s| (s * 1000).max(wait)))).await;
        wait *= 2;
    }
    request().send().await
}

/// A good answer, or what went wrong in words. `service` starts the sentences.
pub fn accepted(reply: web::Reply, service: &str) -> Result<web::Reply, Fault> {
    let (title, message) = match reply.status {
        200..=299 => return Ok(reply),
        401 => return Err(Fault::setup("Not Signed In", format!("{service} did not accept the key. Check it in the settings."))),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {}). Try again later.", reply.status)),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Err(Fault::titled(title, message))
}

pub fn unreadable(service: &str) -> Fault {
    Fault::titled("Unreadable Answer", format!("{service} sent something Tezbar cannot read. Try again later."))
}

/// The JSON of a good answer. `serde_json` itself refuses more than 128 levels of nesting.
pub fn judge(reply: web::Reply, service: &str) -> Result<Value, Fault> {
    accepted(reply, service)?.json().map_err(|_| unreadable(service))
}

/// A key from the settings. It goes into a request header, so only visible ASCII is possible.
pub fn key(preferences: &Value, name: &str, label: &str) -> Result<String, Fault> {
    let value = text(preferences, name).trim();
    if value.is_empty() {
        return Err(Fault::setup("Key Missing", format!("Add your {label} in the extension settings.")));
    }
    if !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Fault::setup("Key Not Valid", format!("The {label} in the extension settings contains characters it cannot have.")));
    }
    Ok(value.to_owned())
}

/// An address with a query, everything in it encoded.
pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    let query: Vec<String> = query.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// Whether a server is on this computer (`near` false) or at least in the user's own network.
pub fn at_home(url: &url::Url, near: bool) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let own = [".local", ".lan", ".home", ".internal", ".home.arpa"];
            name == "localhost" || near && (!name.contains('.') || own.iter().any(|end| name.ends_with(end)))
        }
        Some(url::Host::Ipv4(ip)) => {
            let [a, b, ..] = ip.octets();
            // 100.64.0.0/10 is what private networks such as Tailscale use.
            ip.is_loopback() || near && (ip.is_private() || ip.is_link_local() || a == 100 && (64..128).contains(&b))
        }
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || near && (ip.segments()[0] & 0xfe00 == 0xfc00 || ip.segments()[0] & 0xffc0 == 0xfe80),
        None => false,
    }
}

/// The address of a server the user set, without a slash at its end. Plain http is accepted only
/// for this computer, or with `near` also for the user's own network.
pub fn server(preferences: &Value, name: &str, label: &str, default: &str, near: bool) -> Result<String, Fault> {
    let raw = text(preferences, name).trim();
    let raw = if raw.is_empty() { default } else { raw };
    let wrong = |why: &str| Err(Fault::setup("Address Not Valid", format!("The {label} in the extension settings {why}")));
    let Some(url) = web::safe_link(raw).and_then(|url| url::Url::parse(&url).ok()) else {
        return wrong("has to be a full address that starts with https://");
    };
    if url.scheme() != "https" && !at_home(&url, near) {
        return wrong(if near {
            "has to start with https://. Plain http is only possible inside your own network."
        } else {
            "has to start with https://. Plain http is only possible for a server on this computer."
        });
    }
    if url.query().is_some() || url.fragment().is_some() {
        return wrong("must not contain ? or #");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// "1 site", "2 sites".
pub fn count(number: usize, thing: &str) -> String {
    format!("{number} {thing}{}", if number == 1 { "" } else { "s" })
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// A character as the icon of a row.
pub fn icon(glyph: &str, tint: &str) -> Value {
    json!({"source": glyph, "tintColor": tint})
}

#[derive(Default)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 600);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &ui::clean_line(self.subtitle, 600), None, self.actions);
        let shown = |a: &Value| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty());
        let accessories: Vec<Value> = self.accessories.into_iter().filter(shown).collect();
        item["props"]["accessories"] = Value::Array(accessories);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        if !self.keywords.is_empty() {
            item["props"]["keywords"] = json!(self.keywords);
        }
        item
    }
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(String, String),
    Tags(String, Vec<String>),
    Link(String, String, String),
    Line,
}

impl Fact {
    pub fn label(title: &str, value: impl Into<String>) -> Self {
        Self::Label(title.into(), value.into())
    }

    pub fn link(title: &str, text: &str, url: impl Into<String>) -> Self {
        Self::Link(title.into(), text.into(), url.into())
    }
}

/// Empty values are left out, and so are lines with nothing on one of their sides.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let mut nodes = vec![];
    let mut line = false;
    for fact in facts {
        let node = match fact {
            Fact::Label(title, value) if !value.trim().is_empty() => {
                ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![])
            }
            Fact::Tags(title, tags) if !tags.is_empty() => {
                let item = format!("{prefix}.TagList.Item");
                let tags = tags.into_iter().map(|text| ui::node(&item, json!({"text": ui::clean_line(&text, 200)}), vec![]));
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
    let props = if markdown.is_empty() { json!({}) } else { json!({"markdown": markdown}) };
    let mut panel = ui::node("List.Item.Detail", props, vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), metadata(prefix, facts));
    item["children"] = json!([panel]);
}

/// Marks the action added last as one that destroys something.
pub fn danger(view: &mut View) {
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
}

/// The shortcut of the action added last, for example "cmd+shift+c".
pub fn shortcut(view: &mut View, keys: &str) {
    let (mut modifiers, mut key) = (vec![], String::new());
    for part in keys.to_lowercase().split('+').map(str::trim).filter(|part| !part.is_empty()) {
        match part {
            "cmd" | "command" => modifiers.push("cmd"),
            "ctrl" | "control" => modifiers.push("ctrl"),
            "opt" | "option" | "alt" => modifiers.push("opt"),
            "shift" => modifiers.push("shift"),
            other => key = other.to_owned(),
        }
    }
    if let Some(action) = view.actions.last_mut().filter(|_| !key.is_empty()) {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn refresh(view: &mut View, title: &str) -> String {
    let id = view.action(title, "refresh", Value::Null);
    shortcut(view, "cmd+r");
    id
}

/// A form field. A value typed before a failed attempt and its error come back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: Value, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let default = if default.is_null() { json!("") } else { default };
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

/// Keeps the `kept` fields of what was typed, for the next drawing of the form.
pub fn keep(call: Call, screen: &mut Value, kept: &[&str]) {
    let values = kept.iter().map(|name| ((*name).to_owned(), call.payload["formValues"][*name].clone()));
    screen["values"] = values.collect::<Map<_, _>>().into();
    screen["errors"] = Value::Null;
}

/// Says which fields are wrong, and keeps the `kept` ones of what was typed. A password is not kept.
pub fn invalid(call: Call, screen: &mut Value, kept: &[&str], errors: &[(&str, String)]) -> Fault {
    keep(call, screen, kept);
    screen["errors"] = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect::<Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

/// Blocking work, away from the thread that answers the app.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work was interrupted".to_owned())?
}

/// `N` unpredictable bytes from the operating system.
pub fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "The operating system gave no random numbers")?;
    Ok(bytes)
}

/// An id nobody can guess or meet twice.
pub fn unique() -> Result<String, String> {
    Ok(random::<12>()?.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Milliseconds since 1970.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Local date and time of milliseconds since 1970.
pub fn local(millis: i64) -> String {
    let time = chrono::DateTime::from_timestamp_millis(millis).filter(|_| millis > 0);
    time.map(|time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// "5m ago".
pub fn ago(millis: i64) -> String {
    let minutes = now().saturating_sub(millis) / 60_000;
    match minutes {
        ..=0 => "Just now".into(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        1440..=10_079 => format!("{}d ago", minutes / 1440),
        10_080..=50_399 => format!("{}w ago", minutes / 10_080),
        50_400..=525_599 => format!("{}mo ago", minutes / 43_200),
        _ => format!("{}y ago", minutes / 525_600),
    }
}

/// At most `bytes` bytes of `text`, cut between characters, with an ellipsis if something is missing.
pub fn clip(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let end = (0..=bytes).rev().find(|at| text.is_char_boundary(*at)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// A text as it is, with its line breaks. Nothing in it becomes a picture or a link.
pub fn plain(text: &str) -> String {
    ui::escape_markdown(text).replace('\n', "  \n")
}

/// A code block that `text` cannot close early.
pub fn fence(text: &str, language: &str) -> String {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let marks = "`".repeat(longest.max(2) + 1);
    format!("{marks}{language}\n{}\n{marks}", text.trim_end_matches('\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        let deep = "[".repeat(100_000);
        for (status, body) in [(200, deep.as_str()), (200, "<html>key=1</html>"), (302, ""), (401, ""), (403, ""), (404, ""), (418, ""), (429, ""), (503, "")] {
            let fault = judge(reply(status, body), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
            assert_eq!(fault.settings, status == 401);
        }
    }

    #[test]
    fn servers_need_https_unless_they_are_near() {
        let of = |value: &str, near| server(&json!({"k": value}), "k", "server", "https://d.example", near);
        assert_eq!(of("https://a.example/x/", false).as_deref(), Ok("https://a.example/x"));
        assert_eq!(of("", false).as_deref(), Ok("https://d.example"));
        for here in ["http://localhost:8000", "http://127.0.0.1", "http://[::1]:80"] {
            assert!(of(here, false).is_ok() && of(here, true).is_ok(), "{here}");
        }
        for home in ["http://192.168.1.2:5000", "http://nas:5000", "http://nas.local", "http://100.101.2.3", "http://[fd00::1]"] {
            assert!(of(home, false).is_err() && of(home, true).is_ok(), "{home}");
        }
        for bad in ["http://a.example", "http://8.8.8.8", "http://100.1.2.3", "http://localhost.example", "ftp://a", "a.example", "https://u:p@a.example", "https://a.example/?q", "https://a.example/#x"] {
            let fault = of(bad, true).unwrap_err();
            assert!(fault.settings && !fault.message.contains("a.example"), "{bad}");
        }
    }

    #[test]
    fn a_failed_form_shows_its_input_and_its_error() {
        let screen = json!({"values": {"url": "x"}, "errors": {"url": "Bad"}});
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn shortcuts_are_read_from_settings() {
        let of = |keys: &str| {
            let mut view = View::default();
            view.action("A", "a", Value::Null);
            shortcut(&mut view, keys);
            view.actions[0]["shortcut"].clone()
        };
        assert_eq!(of("Cmd + Option+C"), json!({"modifiers": ["cmd", "opt"], "key": "c"}));
        assert_eq!(of("cmd+shift"), Value::Null);
        assert_eq!(of(""), Value::Null);
    }

    #[test]
    fn texts_are_cut_and_fenced_safely() {
        assert_eq!(clip("Привет", 5), "Пр…");
        assert_eq!(clip("👋👋", 3), "…");
        assert_eq!(fence("a ``` b\n", "text"), "````text\na ``` b\n````");
        assert_eq!(ago(now()), "Just now");
        assert_eq!(ago(now() - 3 * 86_400_000), "3d ago");
        assert_eq!(ago(i64::MIN), format!("{}y ago", now().saturating_sub(i64::MIN) / 60_000 / 525_600));
        assert_eq!(local(-5), "");
    }
}
