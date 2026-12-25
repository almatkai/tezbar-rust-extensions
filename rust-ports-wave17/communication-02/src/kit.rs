//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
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
    /// Where to get what is missing: labels and web addresses.
    pub links: Vec<(String, String)>,
    /// A request was sent and nothing came back, so nobody knows whether it had an effect.
    pub unsure: bool,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, links: vec![], unsure: false }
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

    pub fn link(mut self, label: &str, url: &str) -> Self {
        self.links.push((label.into(), url.into()));
        self
    }

    fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings, "links": self.links})
    }
}

/// What to do after an action.
pub enum After {
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String, String),
    /// Fetch again and show a success message.
    Changed(String, String),
    Push(Value),
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String, String),
    /// Put another screen in the place of this one, with a success message if it has a title.
    Replace(Value, String, String),
}

pub struct Page {
    pub title: String,
    pub root: Value,
    pub poll: Option<u64>,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root, poll: None }
    }
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows. `searching`, `appending`, `forced` and `polling` in it say why.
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

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

/// `why` is the field that tells `load` the reason, or empty.
async fn fill<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, why: &str) {
    let mut screen = top(state);
    if !why.is_empty() {
        screen[why] = json!(true);
    }
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    for reason in ["searching", "polling", "forced"] {
        screen[reason] = json!(false);
    }
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    for link in array(&fault["links"]) {
        ids.push(view.action(link[0].as_str().unwrap_or("Open"), "open", link[1].clone()));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({}))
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
    let mut page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    if screen["server"] == true && page.root["type"] == "List" {
        // Keeps the search field in step when the screen changes.
        page.root["props"]["searchText"] = json!(text(&screen, "query"));
        page.root["props"]["__hasServerSearch"] = json!(true);
        page.root["props"]["filtering"] = json!(false);
    }
    let more = screen["more"] == true && !screen["fault"].is_object();
    let mut reply = view.finish(state, &page.title, page.root);
    reply["hasMore"] = json!(more);
    reply["refreshMs"] = json!(page.poll);
    state["polls"] = json!(page.poll.is_some() || screen["live"] == true);
    reply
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
    receive.recv().map_err(|_| "The data could not be saved".into())
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// A time from a service, shown in the time zone of this computer.
pub fn moment(raw: &str, format: &str) -> String {
    let raw = raw.trim();
    let at = chrono::DateTime::parse_from_rfc3339(raw)
        // Resend writes `2026-04-26 20:21:26.347412+00`.
        .or_else(|_| chrono::DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f%#z"))
        .or_else(|_| chrono::DateTime::parse_from_str(raw, "%Y-%m-%d %H:%M%:z"));
    at.map(|at| at.with_timezone(&chrono::Local).format(format).to_string()).unwrap_or_default()
}

pub const DAY: &str = "%Y-%m-%d";
pub const MINUTE: &str = "%Y-%m-%d %H:%M";

/// Milliseconds since 1970, which services send as a number.
pub fn epoch(value: &Value, format: &str) -> String {
    let at = number(value).filter(|n| n.abs() < 1e15).map(|n| n.trunc());
    let at = at.and_then(|n| format!("{n:.0}").parse().ok()).and_then(chrono::DateTime::from_timestamp_millis);
    at.map(|at| at.with_timezone(&chrono::Local).format(format).to_string()).unwrap_or_default()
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
            fill(app, ctx, state, "").await;
        }
        // The app asks at one fixed interval for every screen of the command.
        "extension:refresh-session" if state["polls"] != true => return Ok(sdk::unchanged()),
        "extension:refresh-session" => fill(app, ctx, state, "polling").await,
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            put(state, screen);
            fill(app, ctx, state, "searching").await;
        }
        // `load` sets `screen["more"]` when there is another page.
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["more"] != true {
                return Ok(sdk::unchanged());
            }
            screen["appending"] = json!(true);
            if let Err(fault) = app.load(ctx, &mut screen).await {
                return Ok(ui::toast("Could Not Load More", &fault.message, false));
            }
            screen["appending"] = json!(false);
            put(state, screen);
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

fn pop(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
}

/// Every action draws the view again with new ids. So a second press of the same key that was
/// waiting meanwhile finds no action and cannot send or delete twice.
async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    if let Some(done) = common(ctx, &verb, &data).await {
        return Ok(done.unwrap_or_else(|error| ui::toast("That Did Not Work", &error, false)));
    }
    let after = match verb.as_str() {
        "back" => {
            // `touched`: loading this screen changed something, such as a mark for unread.
            let touched = top(state)["touched"] == true;
            pop(state);
            // Something below was changed from a screen above it.
            if state["stale"].take() == true || touched { After::Reload } else { After::Redraw }
        }
        "refresh" => {
            fill(app, ctx, state, "forced").await;
            After::Redraw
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
        After::Redraw => None,
        After::Said(title, message) => Some((title, message)),
        After::Reload => {
            fill(app, ctx, state, "").await;
            None
        }
        After::Changed(title, message) => {
            fill(app, ctx, state, "forced").await;
            state["stale"] = json!(true);
            Some((title, message))
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            fill(app, ctx, state, "").await;
            None
        }
        After::Done(title, message) => {
            pop(state);
            fill(app, ctx, state, "forced").await;
            state["stale"] = json!(true);
            Some((title, message))
        }
        After::Replace(screen, title, message) => {
            put(state, screen);
            fill(app, ctx, state, "").await;
            if !title.is_empty() {
                state["stale"] = json!(true);
            }
            Some((title, message)).filter(|(title, _)| !title.is_empty())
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
    let question = json!({
        "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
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
pub async fn write(request: web::Request) -> Result<web::Reply, Fault> {
    request.send().await.map_err(|error| Fault {
        unsure: true,
        ..Fault::titled("No Answer", format!("{error} The change may still have gone through; refresh and look before trying again."))
    })
}

/// The JSON of a good answer, or what went wrong in words. `service` starts the sentences.
pub fn judge(reply: web::Reply, service: &str) -> Result<Value, Fault> {
    let (title, message) = match reply.status {
        200..=299 => {
            return reply.json().map_err(|_| Fault::titled("Unreadable Answer", format!("{service} sent something that is not valid JSON. Try again later.")));
        }
        401 => ("Key Not Accepted", format!("{service} did not accept the key.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {}). Try again later.", reply.status)),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    // A server that failed in the middle of a change may have done it.
    Err(Fault { unsure: reply.status >= 500, ..Fault::titled(title, message) })
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// A finite number, also when the service wrote it as text.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite())
}

/// Random bytes as lower-case hexadecimal.
pub fn random_hex(bytes: usize) -> Result<String, String> {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// The text on the clipboard, without the space around it.
pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| "Tezbar could not read the clipboard")?;
    Ok(reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().trim().to_owned())
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The entries of `value` that are objects.
pub fn objects(value: &Value) -> Vec<Value> {
    array(value).iter().filter(|entry| entry.is_object()).cloned().collect()
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn title_case(raw: &str) -> String {
    raw.split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether every word of `query` is somewhere in `fields`.
pub fn hit(query: &str, fields: &[&str]) -> bool {
    let fields = fields.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| fields.contains(word))
}

/// The first `count` characters, with a mark when something is missing.
pub fn short(raw: &str, count: usize) -> String {
    let line = ui::clean_line(raw, count.saturating_mul(8));
    if line.chars().count() <= count {
        return line;
    }
    format!("{}…", line.chars().take(count).collect::<String>().trim_end())
}

/// `1.4 MB`
pub fn size(bytes: u64) -> String {
    let (mut amount, mut unit) = (bytes, 0);
    let mut rest = 0;
    while amount >= 1024 && unit < 3 {
        rest = amount % 1024;
        amount /= 1024;
        unit += 1;
    }
    let name = ["B", "KB", "MB", "GB"][unit];
    if unit == 0 { format!("{amount} {name}") } else { format!("{amount}.{} {name}", rest * 10 / 1024) }
}

/// `1 domain`, `2 domains`
pub fn count(number: usize, word: &str) -> String {
    format!("{number} {word}{}", if number == 1 { "" } else { "s" })
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// The app draws only some of the built-in icons, and reads only the part of a name after its last
/// dash. The others are characters here.
pub fn icon(name: &str, tint: &str) -> Value {
    let glyph = match name {
        "calendar" => "▦",
        "circle" => "○",
        "circle-filled" => "●",
        "envelope" => "✉",
        "key" => "⚿",
        "message" => "❝",
        "person" => "☺",
        "star" => "★",
        "reply" => "↩",
        _ => return json!({"source": format!("raycast-{name}"), "tintColor": tint}),
    };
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
        let title = ui::clean_line(self.title, 300);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &ui::clean_line(self.subtitle, 300), None, self.actions);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let filled = |a: &Value| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty());
        item["props"]["accessories"] = self.accessories.into_iter().filter(filled).collect();
        if !self.keywords.is_empty() {
            item["props"]["keywords"] = json!(self.keywords);
        }
        item
    }
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// A Detail with label rows at its side. Empty values are left out.
pub fn detail(markdown: &str, rows: &[(&str, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    let labels = labels("Detail.Metadata", rows);
    if !labels.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), labels);
    }
    root
}

fn labels(kind: &str, rows: &[(&str, String)]) -> Vec<Value> {
    rows.iter()
        .map(|(title, value)| (title, ui::clean_line(value, 1000)))
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| ui::node(&format!("{kind}.Label"), json!({"title": title, "text": value}), vec![]))
        .collect()
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: &[(&str, String)]) {
    let kind = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node(kind, json!({}), labels(kind, rows));
    item["children"] = json!([panel]);
}

/// The choice in a dropdown of a list.
pub fn choice(payload: &Value) -> &str {
    text(&payload["formValues"], "value")
}

/// Whether something may be sent. After an attempt without an answer the user has to say so.
/// `sent` keeps the outcome for the next time.
pub async fn sendable(ctx: &ExtensionContext, screen: &Value) -> Result<bool, String> {
    if screen["unsure"] != true {
        return Ok(true);
    }
    confirm(ctx, "Send Again?", "There was no answer the last time, so it may already have gone through. Look before you send it again, or it may happen twice.", "Send Again").await
}

pub fn sent<T>(screen: &mut Value, result: Result<T, Fault>) -> Result<T, Fault> {
    screen["unsure"] = json!(result.as_ref().is_err_and(|fault| fault.unsure));
    result
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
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
            children = array(value).iter().map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![])).collect();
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

/// What was typed into a field, without the space around it.
pub fn entered<'a>(payload: &'a Value, field: &str) -> &'a str {
    text(&payload["formValues"], field).trim()
}

/// A checkbox. The app sends a boolean, older versions sent text.
pub fn ticked(payload: &Value, field: &str) -> bool {
    let value = &payload["formValues"][field];
    value == true || value == "true"
}

/// The files chosen in a file picker.
pub fn files(payload: &Value, field: &str) -> Vec<String> {
    let value = &payload["formValues"][field];
    let one = value.as_str().filter(|path| !path.is_empty()).map(str::to_owned);
    array(value).iter().filter_map(|path| Some(path.as_str()?.to_owned())).chain(one).collect()
}

/// Keeps what was typed, except secrets, for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !name.to_lowercase().contains("secret"));
    }
    screen["values"] = values;
    screen["errors"] = Value::Null;
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    typed(screen, payload);
    screen["errors"] = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect::<serde_json::Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

pub fn valid_address(raw: &str) -> bool {
    let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, ',' | ';' | '<' | '>' | '"');
    let halves = raw.split_once('@');
    halves.is_some_and(|(user, host)| !user.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !host.contains('@')) && !raw.contains(bad)
}

/// The address in `Name <address>`, or the whole text.
pub fn bare_address(entry: &str) -> &str {
    entry.trim().strip_suffix('>').and_then(|entry| entry.rsplit_once('<')).map_or(entry.trim(), |(_, address)| address.trim())
}

/// E-mail addresses separated by commas, semicolons or lines; also in the form `Name <address>`,
/// which is kept.
pub fn addresses(raw: &str) -> Result<Vec<String>, String> {
    let (mut found, mut part, mut quoted) = (Vec::<String>::new(), String::new(), false);
    let mut parts = vec![];
    for c in raw.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                part.push(c);
            }
            ',' | ';' | '\n' if !quoted => parts.push(std::mem::take(&mut part)),
            c => part.push(c),
        }
    }
    parts.push(part);
    for entry in parts.iter().map(|entry| entry.trim()).filter(|entry| !entry.is_empty()) {
        if !valid_address(bare_address(entry)) {
            return Err(format!("“{}” is not an e-mail address", ui::clean_line(entry, 80)));
        }
        if !found.iter().any(|known| bare_address(known).eq_ignore_ascii_case(bare_address(entry))) {
            found.push(ui::clean_line(entry, 400));
        }
    }
    Ok(found)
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

/// Markdown that somebody else wrote, without pictures and HTML: a picture address could carry what
/// the text says to a stranger as soon as it is shown.
pub fn tame(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<&str> = None;
    for line in markdown.lines() {
        let begin = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|mark| begin.starts_with(mark));
        match (fence, mark) {
            (None, Some(mark)) => fence = Some(mark),
            (Some(open), Some(mark)) if open == mark => fence = None,
            _ => {}
        }
        // Also in code, in case the app sees the borders of the code elsewhere.
        let line = line.replace("![", "! [");
        out.push_str(&if fence.is_some() || mark.is_some() { line } else { line.replace('<', "\\<") });
        out.push('\n');
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_sizes_and_faults() {
        assert_eq!((moment("нет", "%Y"), moment("2026-06-10T12:00:00Z", "%Y")), (String::new(), "2026".into()));
        for raw in ["2026-06-10 12:00:00.347412+00", "2026-06-10 12:00+00:00", "2026-06-10 12:00:00+00:00"] {
            assert_eq!(moment(raw, "%Y-%m"), "2026-06", "{raw}");
        }
        assert_eq!((epoch(&json!(1781092800000u64), "%Y"), epoch(&json!("x"), "%Y"), epoch(&json!(1e300), "%Y")), ("2026".into(), String::new(), String::new()));
        assert_eq!((size(512), size(1536), size(5 * 1024 * 1024)), ("512 B".into(), "1.5 KB".into(), "5.0 MB".into()));
        assert_eq!(size(u64::MAX).split(' ').next_back(), Some("GB"));
        assert_eq!(String::from(Fault::titled("A", "b")), "A: b");
        assert_eq!((count(1, "row"), count(0, "row")), ("1 row".into(), "0 rows".into()));
        assert_eq!((short("Привет, мир", 6), short("a  b", 9)), ("Привет…".into(), "a b".into()));
    }

    #[test]
    fn address_lists_are_checked() {
        assert_eq!(addresses("a@b.example, \"Doe, Jane\" <jane@c.example>;A@B.example\n").unwrap(), ["a@b.example", "\"Doe, Jane\" <jane@c.example>"]);
        assert!(addresses(" , ").unwrap().is_empty());
        for bad in ["alice", "a@b", "a@b.example c@d.example", "@b.example", "Анна <нет>", "a@.example"] {
            assert!(addresses(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
            assert_eq!(fault.unsure, status == 503);
        }
        assert_eq!((number(&json!("1.5")), number(&json!("NaN")), number(&json!(null))), (Some(1.5), None, None));
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
        assert_eq!(random_hex(16).unwrap().len(), 32);
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x", "tokenSecret": "s3"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
        assert_eq!(files(&json!({"formValues": {"f": ["/a", 1], "g": "/b"}}), "f"), ["/a"]);
        assert_eq!(files(&json!({"formValues": {"g": "/b"}}), "g"), ["/b"]);
    }

    #[test]
    fn foreign_markdown_loads_nothing() {
        assert_eq!(tame("a <img src=x> ![p](https://x)\n```rs\nVec<u8> ![a](b)\n```\n<b>"), "a \\<img src=x> ! [p](https://x)\n```rs\nVec<u8> ! [a](b)\n```\n\\<b>");
        assert!(!tame("```\n~~~\n![a](b)\n```\n![c](d)").contains("!["));
    }
}
