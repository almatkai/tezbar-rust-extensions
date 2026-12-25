//! What the extensions of this lane share: a stack of screens, forms, questions and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any requests, so going back or redrawing costs nothing.
use serde_json::{json, Value};
use std::{collections::BTreeMap, future::Future, sync::{Arc, Mutex, OnceLock}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// A problem the user can act on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The settings can solve it.
    pub setup: bool,
    /// A page that helps: its title and address.
    pub page: Option<(&'static str, String)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        let setup = message.contains("settings");
        Self { setup, ..Self::titled("Something Went Wrong", message) }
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
        Self { title: title.into(), message: message.into(), ..Self::default() }
    }

    /// Something has to be entered in the settings.
    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { setup: true, ..Self::titled(title, message) }
    }

    pub fn page(mut self, title: &'static str, url: &str) -> Self {
        self.page = Some((title, url.to_owned()));
        self
    }

    pub fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "setup": self.setup, "page": self.page})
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
    /// Leave this screen and fetch the one below again, with a message there.
    Return(String, String),
}

pub trait App: Sync {
    fn home(&self) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// Fetches the next part of a long list.
    fn more(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        async { Ok(()) }
    }
    /// The app asked for a new drawing, by the clock.
    fn tick(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send {
        async { Ok(After::Stay) }
    }
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    /// Search field, menu and columns of a list, which stay when loading it failed.
    fn frame(&self, screen: &Value, _view: &mut View) -> Value {
        searched(screen, "Search")
    }
    fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send;
}

/// How a list is searched, in `screen["search"]`: with a request for each text, or in what is
/// already there. Without it the app filters the rows itself.
pub const REMOTE: &str = "remote";
pub const LOCAL: &str = "local";

/// The properties of a list that this extension searches itself.
pub fn searched(screen: &Value, hint: &str) -> Value {
    json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"), "searchBarPlaceholder": hint})
}

/// Sets a field of a JSON object; anything else stays as it is.
pub fn set(target: &mut Value, name: &str, value: impl Into<Value>) {
    if let Some(fields) = target.as_object_mut() {
        fields.insert(name.to_owned(), value.into());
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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    let fault = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    set(&mut screen, "fault", fault);
    put(state, screen);
}

fn fault_root(app: &impl App, screen: &Value, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    let mut ids = vec![];
    if fault["setup"] == true {
        ids.push(view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(title), Some(url)) = (fault["page"][0].as_str(), fault["page"][1].as_str()) {
        ids.push(view.action(title, "open", url));
    }
    ids.push(refresh(view));
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["search"].is_string() {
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

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "settings" => open_settings(ctx).await,
        "say" => Ok(ui::toast(text(data, "title"), text(data, "message"), true)),
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let session = text(payload, "sessionId");
    if op == "extension:run-command" {
        *state = json!({"stack": [app.home()]});
    }
    let mut screen = top(state);
    set(&mut screen, "session", session);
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
            let mode = text(&screen, "search").to_owned();
            if mode.is_empty() {
                return Ok(sdk::unchanged());
            }
            set(&mut screen, "query", ui::clean_line(text(payload, "searchText"), 4096));
            put(state, screen);
            if mode == REMOTE {
                // Waits for a pause in typing; a newer text cancels this call.
                tokio::time::sleep(Duration::from_millis(250)).await;
                load(app, ctx, state).await;
            }
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        "extension:dispose-session" => {
            forget(session);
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
        "back" => {
            leave(state);
            return Ok(draw(app, state));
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
            enter(app, ctx, state, screen).await;
            draw(app, state)
        }
        Ok(After::Return(title, message)) => {
            leave(state);
            load(app, ctx, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

async fn enter<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, mut screen: Value) {
    let session = top(state)["session"].clone();
    set(&mut screen, "session", session);
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.push(screen);
    }
    load(app, ctx, state).await;
}

/// Asks before something that cannot be undone, costs money or that others will notice.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 200), "message": plain(message, 5000),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

/// Puts one value into a store.
pub async fn remember(ctx: &ExtensionContext, store: &str, name: &'static str, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, store, move |saved| {
        set(saved, name, value);
        Ok(())
    })
    .await?;
    Ok(())
}

// ---- Long lists ----
//
// Rows of a session that are too many to carry in its state.

static SHELF: Mutex<BTreeMap<String, Arc<Vec<Value>>>> = Mutex::new(BTreeMap::new());

pub fn shelve(screen: &Value, rows: Vec<Value>) {
    if let Ok(mut shelf) = SHELF.lock() {
        shelf.insert(text(screen, "session").to_owned(), Arc::new(rows));
    }
}

pub fn shelved(screen: &Value) -> Arc<Vec<Value>> {
    SHELF.lock().ok().and_then(|shelf| shelf.get(text(screen, "session")).cloned()).unwrap_or_default()
}

fn forget(session: &str) {
    if let Ok(mut shelf) = SHELF.lock() {
        shelf.remove(session);
    }
}

// ---- Requests ----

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

/// For answers that are not read as a whole. It follows no redirect and sends no referrer.
pub fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let made = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .connect_timeout(Duration::from_secs(60))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref().ok_or_else(|| "Could not start the HTTP client.".into())
}

/// Tests only: the same rerouting as `web::Request`.
pub fn routed(url: &url::Url) -> url::Url {
    #[cfg(feature = "fixture-network")]
    if let Ok(mut base) = url::Url::parse(&std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").unwrap_or_default()) {
        base.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
        base.set_query(url.query());
        return base;
    }
    url.clone()
}

/// What a failed status means, in words. `service` starts the sentences.
pub fn refused(status: u16, service: &str) -> Fault {
    let (title, message) = match status {
        401 => return Fault::setup("Not Accepted", format!("{service} did not accept the key or sign-in. Check it in the extension settings.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not have this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {status}). Try again later.")),
        _ => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Fault::titled(title, message)
}

pub fn unreadable(service: &str) -> Fault {
    Fault::titled("Unexpected Answer", format!("{service} sent an answer that could not be read."))
}

/// The JSON of a good answer. `serde_json` refuses anything nested deeper than 128 levels.
pub fn judge(reply: &web::Reply, service: &str) -> Result<Value, Fault> {
    if !reply.ok() {
        return Err(refused(reply.status, service));
    }
    reply.json().map_err(|_| unreadable(service))
}

/// A change that was sent and got no answer may have happened all the same.
pub fn unsure(error: &str, check: &str) -> Fault {
    Fault::titled("No Confirmation", format!("{error} The request may have arrived all the same. {check}"))
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    if query.is_empty() { base.to_owned() } else { format!("{base}?{}", query.join("&")) }
}

/// The address of a server the user runs, from the settings: with a scheme and without a slash at
/// its end. An address that holds a password is refused, because addresses are shown.
pub fn server(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let full = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let url = url::Url::parse(&web::safe_link(&full)?).ok()?;
    (url.query().is_none() && url.fragment().is_none()).then(|| url.as_str().trim_end_matches('/').to_owned())
}

// ---- Values from outside ----

/// Characters that turn the direction of the text around them or are not seen at all.
fn hidden(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Text of several lines without control and direction characters.
pub fn plain(raw: &str, max_bytes: usize) -> String {
    ui::bounded(raw, max_bytes).replace(hidden, "")
}

/// The same as one line.
pub fn line(raw: &str) -> String {
    ui::clean_line(raw, 600).replace(hidden, "")
}

/// Text from outside, for a markdown page.
pub fn quoted(raw: &str) -> String {
    ui::escape_markdown(&plain(raw, 20_000))
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A finite number, also when the service wrote it as text.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite())
}

/// A whole number, also when the service wrote it as text.
pub fn int(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// One clean line from any JSON scalar; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => line(text),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

pub fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// 419817 becomes "419,817".
pub fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::from(if number < 0 { "-" } else { "" });
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// "1 item", "2 items"
pub fn count(number: usize, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{} {one}s", thousands(i64::try_from(number).unwrap_or(i64::MAX))) }
}

/// A size in steps of 1024, with one decimal.
pub fn bytes(value: &Value) -> String {
    let mut size = number(value).unwrap_or(0.0).max(0.0);
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB"] {
        if size < 1024.0 {
            break;
        }
        (size, unit) = (size / 1024.0, next);
    }
    if unit == "B" { format!("{size:.0} B") } else { format!("{size:.1} {unit}") }
}

/// "2026-01-31 14:05" in the time zone of this computer.
pub fn when(moment: chrono::DateTime<chrono::Utc>) -> String {
    moment.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()
}

/// A time as services write it, such as "2026-01-31T14:05:00.000Z".
pub fn moment(value: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?).ok().map(|t| t.to_utc())
}

/// The address of a picture the app can load; empty when there is none.
pub fn picture(value: &Value) -> String {
    let link = web::safe_link(value.as_str().unwrap_or_default()).filter(|link| link.starts_with("https://"));
    link.map(|link| link.replace('(', "%28").replace(')', "%29")).unwrap_or_default()
}

pub fn preference(payload: &Value, name: &str) -> String {
    text(&payload["preferences"], name).trim().to_owned()
}

/// A key that goes into a header, or nothing when it is missing or cannot be one.
pub fn key_from(payload: &Value, name: &str) -> Option<String> {
    Some(preference(payload, name)).filter(|key| !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| (0x21..=0x7e).contains(&b)))
}

/// The value of an `Authorization` header for a name and a password.
pub fn basic(name: &str, password: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    format!("Basic {}", STANDARD.encode(format!("{name}:{password}")))
}

// ---- Rows ----

/// A list row. Outside text is cut to one line.
pub fn row(id: &str, title: &str, subtitle: &str, icon: impl Into<Value>, notes: &[&str], actions: Vec<String>) -> Value {
    let title = line(title);
    let mut item = ui::list_item(id, if title.is_empty() { "Untitled" } else { &title }, &line(subtitle), None, actions);
    let icon = icon.into();
    if icon != "" {
        item["props"]["icon"] = icon;
    }
    item["props"]["accessories"] = notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": line(n)})).collect();
    item
}

pub fn tinted(icon: &str, color: &str) -> Value {
    json!({"source": icon, "tintColor": color})
}

/// A tile of a grid. Without a picture it shows `glyph`.
pub fn tile(id: &str, title: &str, subtitle: &str, image: &str, glyph: &str, actions: Vec<String>) -> Value {
    let title = line(title);
    let content = if image.is_empty() { glyph } else { image };
    let props = json!({
        "id": id, "title": if title.is_empty() { "Untitled" } else { &title },
        "subtitle": line(subtitle), "content": content, "actionIds": actions,
    });
    ui::node("Grid.Item", props, vec![])
}

/// What the panel beside a list row is called in the names of its nodes.
pub const ASIDE: &str = "List.Item.Detail";

/// A row of a metadata panel; nothing when the value is empty. `kind` is "Detail" or `ASIDE`.
pub fn label(kind: &str, title: &str, value: &str) -> Option<Value> {
    let value = ui::clean_line(&plain(value, 1000), 1000);
    (!value.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": value}), vec![]))
}

pub fn link(kind: &str, title: &str, shown: &str, url: &str) -> Option<Value> {
    let target = web::safe_link(url)?;
    Some(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": line(shown), "target": target}), vec![]))
}

/// The panel beside a row, for a list with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: Vec<Option<Value>>) {
    let mut panel = ui::node(ASIDE, json!({"markdown": markdown}), vec![]);
    let rows: Vec<Value> = rows.into_iter().flatten().collect();
    if !rows.is_empty() {
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    }
    item["children"] = json!([panel]);
}

/// A page of markdown with a metadata panel.
pub fn detail(markdown: &str, rows: Vec<Option<Value>>, actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    let rows: Vec<Value> = rows.into_iter().flatten().collect();
    if !rows.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    }
    root
}

/// The shortcut of the action added last.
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

// ---- Forms ----

/// A form field. A value typed before a failed attempt, and what is wrong with it, come from
/// `screen`. `extra` holds more properties; its `options` are `[value, title]` pairs.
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

/// A field for one file. Its value is a list of paths.
pub fn one_file(id: &str, title: &str, screen: &Value) -> Value {
    field("FilePicker", id, title, screen, json!([]), json!({"allowMultipleSelection": false, "canChooseDirectories": false}))
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

pub fn form(fields: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), fields)
}

/// Keeps what was typed for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    set(screen, "values", payload["formValues"].clone());
    set(screen, "errors", Value::Null);
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    typed(screen, payload);
    let marks: serde_json::Map<_, _> = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect();
    set(screen, "errors", marks);
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

/// What was typed into a text field.
pub fn entered(payload: &Value, id: &str) -> String {
    text(&payload["formValues"], id).trim().to_owned()
}

/// The first file chosen in a file field.
pub fn picked(payload: &Value, id: &str) -> Option<std::path::PathBuf> {
    let value = &payload["formValues"][id];
    let path = value[0].as_str().or(value.as_str())?.trim();
    (!path.is_empty()).then(|| path.into())
}

// ---- Work ----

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

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_from_outside_become_text() {
        assert_eq!([thousands(419_817), thousands(-1_000), thousands(12)], ["419,817", "-1,000", "12"]);
        assert_eq!([count(1, "file"), count(0, "file"), count(1200, "file")], ["1 file", "0 files", "1,200 files"]);
        assert_eq!([bytes(&json!(0)), bytes(&json!(1536)), bytes(&json!(5_368_709_120u64)), bytes(&json!("x"))], ["0 B", "1.5 KB", "5.0 GB", "0 B"]);
        assert_eq!((clip("Привет, мир", 6), clip("🎬", 3)), ("Привет…".into(), "🎬".into()));
        assert_eq!((int(&json!("12")), number(&json!("1.5")), int(&json!([]))), (Some(12), Some(1.5), None));
        assert_eq!((show(&json!(7)), show(&json!("a\nb\u{1b}[31m")), show(&json!({}))), ("7".into(), "a b[31m".into(), String::new()));
        assert_eq!(line("exe\u{202e}gpj.a"), "exegpj.a");
        assert_eq!(picture(&json!("https://a.b/c(1).jpg")), "https://a.b/c%281%29.jpg");
        assert_eq!(picture(&json!("http://a.b/c.jpg")), "");
        assert_eq!(address("https://a.b/c", &[("q", "Дом & сад")]), "https://a.b/c?q=%D0%94%D0%BE%D0%BC%20%26%20%D1%81%D0%B0%D0%B4");
        assert_eq!(moment(&json!("2026-01-31T14:05:00.123Z")).map(|t| t.timestamp()), Some(1_769_868_300));
        assert_eq!(moment(&json!("soon")), None);
    }

    #[test]
    fn a_server_is_a_plain_web_address() {
        assert_eq!(server(" http://10.0.0.2:8090/ ").as_deref(), Some("http://10.0.0.2:8090"));
        assert_eq!(server("nas.local:8090").as_deref(), Some("http://nas.local:8090"));
        assert_eq!(server("https://a.b/sub/").as_deref(), Some("https://a.b/sub"));
        for bad in ["", "ftp://a.b", "http://user:pw@a.b", "http://a.b/?x=1", "http://a.b/#x", "javascript:alert(1)"] {
            assert_eq!(server(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_failed_status_becomes_a_sentence() {
        for status in [302, 401, 403, 404, 418, 429, 503] {
            assert!(refused(status, "The API").message.starts_with("The API"), "{status}");
        }
        assert!(refused(401, "The API").setup && !refused(404, "The API").setup);
    }

    #[test]
    fn a_form_keeps_what_was_typed() {
        let mut screen = json!({});
        let payload = json!({"formValues": {"a": "typed", "f": ["/x/y"], "g": []}});
        assert_eq!(invalid(&mut screen, &payload, &[("a", "Too short".into())]).message, "Too short");
        let node = field("TextField", "a", "A", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!((&node["props"]["defaultValue"], &node["props"]["error"]), (&json!("typed"), &json!("Too short")));
        let node = field("Dropdown", "b", "B", &screen, json!("x"), json!({"options": [["x", "X"]]}));
        assert_eq!((&node["props"]["defaultValue"], &node["children"][0]["props"]["title"]), (&json!("x"), &json!("X")));
        assert_eq!((picked(&payload, "f"), picked(&payload, "g"), picked(&payload, "a")), (Some("/x/y".into()), None, Some("typed".into())));
    }

    #[test]
    fn long_lists_belong_to_their_session() {
        let (one, two) = (json!({"session": "kit-1"}), json!({"session": "kit-2"}));
        shelve(&one, vec![json!(1)]);
        assert_eq!((shelved(&one).len(), shelved(&two).len()), (1, 0));
        forget("kit-1");
        assert!(shelved(&one).is_empty());
    }
}
