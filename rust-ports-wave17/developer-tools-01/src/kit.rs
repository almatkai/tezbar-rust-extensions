//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use chrono::{DateTime, Local, Utc};
use regex::Regex;
use reqwest::Method;
use serde_json::{json, Value};
use std::{future::Future, sync::OnceLock, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

pub const ROWS: usize = 100;
const GENERAL: &str = "Something Went Wrong";

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The HTTP status behind it, or 0.
    pub status: u16,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// Where to get what is missing: label and address.
    pub link: Option<(String, String)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: GENERAL.into(), message, status: 0, settings: false, link: None }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn unknown() -> Self {
        "That action is not available any more. Refresh and try again.".into()
    }

    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), ..Self::from(message.into()) }
    }

    pub fn setup(title: &str, message: impl Into<String>, link: Option<(&str, &str)>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            status: 0,
            settings: true,
            link: link.map(|(label, url)| (label.into(), url.into())),
        }
    }

    /// One line, for a command without a view.
    pub fn line(self) -> String {
        if self.title == GENERAL { self.message } else { format!("{}: {}", self.title, self.message) }
    }

    fn json(&self) -> Value {
        let link = self.link.as_ref().map(|(label, url)| json!([label, url]));
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": link})
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String, String),
    /// Fetch again and show a success message. `screen["clear"]` also empties the search field.
    Changed(String, String),
    Push(Value),
    /// Leave this screen, refresh the one below and show a success message there. The screen
    /// below gets `screen["carry"]`, the changed item, as its `item`.
    Done(String, String),
    /// The command has done its work: `title`, `message` and optional `links` (label, address).
    Finished(Value),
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
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> Page;
    /// Whether `screen` is fetched again on its own, as often as the manifest says.
    fn live(&self, _screen: &Value) -> bool {
        false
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
    screen["appending"] = json!(false);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page(app_page: &Value, view: &mut View) -> Page {
    let fault = &app_page["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if app_page["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({"__hasServerSearch": true, "filtering": false}))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

fn finished_page(done: &Value, view: &mut View) -> Page {
    let mut ids: Vec<String> = array(&done["links"])
        .iter()
        .map(|link| view.action(link[0].as_str().unwrap_or("Open"), "open", link[1].clone()))
        .collect();
    ids.push(view.action("Start Again", "again", Value::Null));
    let (title, message) = (text(done, "title"), text(done, "message"));
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), prose(message));
    Page::new(title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page: Page = if screen["fault"].is_object() {
        fault_page(&screen, &mut view)
    } else if screen["finished"].is_object() {
        finished_page(&screen["finished"], &mut view)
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
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["stack"] = json!([app.home(payload)]);
            load(app, ctx, state).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true && screen["local"] != true {
                return Ok(sdk::unchanged());
            }
            let fetch = screen["server"] == true;
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["shown"] = Value::Null;
            put(state, screen);
            if fetch {
                load(app, ctx, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["local"] == true {
                screen["shown"] = json!(shown(&screen) + ROWS);
                put(state, screen);
                return Ok(draw(app, state));
            }
            if screen["more"].is_null() || screen["more"] == false {
                return Ok(sdk::unchanged());
            }
            screen["appending"] = json!(true);
            if let Err(fault) = app.load(ctx, &mut screen).await {
                return Ok(ui::toast("Could Not Load More", &fault.message, false));
            }
            put(state, screen);
        }
        "extension:refresh-session" => {
            let mut screen = top(state);
            let before = screen.clone();
            // A failure is no reason to take away what is on screen; the next round tries again.
            if screen["fault"].is_object() || !app.live(&screen) || app.load(ctx, &mut screen).await.is_err() || screen == before {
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
    if let Some(done) = common(ctx, &verb, &data).await {
        return Ok(done.unwrap_or_else(|error| ui::toast("That Did Not Work", &error, false)));
    }
    let after = match verb.as_str() {
        "back" => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            // Something below was changed from a screen above it.
            if state["stale"].take() == true { After::Reload } else { After::Redraw }
        }
        "refresh" => After::Reload,
        "again" => {
            state["stack"] = json!([app.home(payload)]);
            After::Reload
        }
        "push" => After::Push(data),
        // A dropdown: remember the choice, then redraw, or reload if the server filters.
        "set" | "set-load" => {
            let mut screen = top(state);
            screen[text(&data, "key")] = payload["formValues"]["value"].clone();
            put(state, screen);
            if verb == "set" { After::Redraw } else { After::Reload }
        }
        _ => {
            let mut screen = top(state);
            let result = app.act(ctx, &verb, data, payload, &mut screen).await;
            if screen["stale"].take() == true {
                state["stale"] = json!(true);
            }
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
            }
        }
    };
    Ok(match after {
        After::Stay => sdk::unchanged(),
        After::Redraw => draw(app, state),
        After::Said(title, message) => with_toast(draw(app, state), &title, &message, true),
        After::Reload => {
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Changed(title, message) => {
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            let mut screen = top(state);
            let clear = screen["clear"].take() == true;
            put(state, screen);
            let mut reply = with_toast(draw(app, state), &title, &message, true);
            if let (true, Some(effects)) = (clear, reply["effects"].as_array_mut()) {
                effects.push(json!({"kind": "clear-search"}));
            }
            reply
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                // The app empties the search field when another screen opens.
                if let Some(below) = stack.last_mut().filter(|s| s["local"] == true) {
                    below["query"] = Value::Null;
                }
                stack.push(screen);
            }
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Done(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                let left = stack.pop().unwrap_or_default();
                if let (true, Some(below)) = (left["carry"].is_object(), stack.last_mut()) {
                    below["item"] = left["carry"].clone();
                }
            }
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Finished(finished) => {
            state["stack"] = json!([{"finished": finished}]);
            draw(app, state)
        }
    })
}

/// How many rows of a `local` screen are on show.
pub fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().map_or(ROWS, |n| n as usize)
}

/// For a screen with `local` set: the rows that contain every typed word, as many as are on
/// screen, and whether there are more.
pub fn matching(screen: &Value, words: impl Fn(&Value) -> String) -> (Vec<&Value>, bool) {
    let query = text(screen, "query").to_lowercase();
    let mut rows: Vec<&Value> = array(&screen["rows"])
        .iter()
        .filter(|row| {
            let words = words(row).to_lowercase();
            query.split_whitespace().all(|part| words.contains(part))
        })
        .collect();
    let more = rows.len() > shown(screen);
    rows.truncate(shown(screen));
    (rows, more)
}

/// The list properties of a screen with `local` set.
pub fn local(placeholder: &str, more: bool) -> Value {
    json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": placeholder,
           "pagination": {"hasMore": more}})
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

/// A read. Rate limits and server trouble are waited out once; use it for reads only.
pub async fn read(request: impl Fn() -> web::Request, any_certificate: bool) -> Result<web::Reply, String> {
    let reply = transport::send(request(), any_certificate).await?;
    if !matches!(reply.status, 429 | 502 | 503 | 504) {
        return Ok(reply);
    }
    let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
    if asked.is_some_and(|seconds| seconds > 2) {
        return Ok(reply);
    }
    let wait = if cfg!(feature = "fixture-network") { 20 } else { asked.map_or(300, |s| s * 1000).max(300) };
    tokio::time::sleep(Duration::from_millis(wait)).await;
    transport::send(request(), any_certificate).await
}

/// A change. It is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request, any_certificate: bool) -> Result<web::Reply, String> {
    transport::send(request, any_certificate).await.map_err(|error| {
        format!("{error} The change may still have gone through; refresh and look before trying again.")
    })
}

/// What the service says went wrong, without the user's keys.
fn complaint(body: &Value, secrets: &[String]) -> String {
    let said = [&body["message"], &body["error_description"], &body["error"], &body["error"]["message"], &body["detail"], &body["errors"][0],
                &body["errors"][0]["message"], &body["errorMessages"][0]]
        .into_iter()
        .chain(body["errors"].as_object().into_iter().flat_map(|fields| fields.values()))
        .find_map(|v| v.as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or_default();
    let mut line = ui::clean_line(said, 300);
    for secret in secrets.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        line = line.replace(secret, "[hidden]");
    }
    line
}

/// The JSON of an answer. An empty body is `null`.
fn answer(reply: web::Reply, secrets: &[String]) -> Result<Value, Fault> {
    if reply.ok() {
        let empty = reply.body.iter().all(u8::is_ascii_whitespace);
        return if empty { Ok(Value::Null) } else { Ok(reply.json()?) };
    }
    let said = reply.json().map(|body| complaint(&body, secrets)).unwrap_or_default();
    let status = reply.status;
    let general = reply.success().err().unwrap_or_default();
    let fault = match status {
        401 | 403 => Fault::setup("Access Refused", format!("{general} {said}").trim().to_owned(), None),
        400..=428 if !said.is_empty() => said.into(),
        _ => general.into(),
    };
    Err(Fault { status, ..fault })
}

/// A service with the headers that sign a request in.
#[derive(Clone, Default)]
pub struct Service {
    headers: Vec<(String, String)>,
    secrets: Vec<String>,
    http: bool,
    any_certificate: bool,
}

impl Service {
    /// `value` is what the header `name` holds, and `secret` the part nobody may see.
    pub fn new(name: &str, value: impl Into<String>, secret: &str) -> Self {
        Self {
            headers: vec![(name.into(), value.into()), ("Accept".into(), "application/json".into())],
            secrets: vec![secret.into()],
            http: false,
            any_certificate: false,
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.retain(|(known, _)| !known.eq_ignore_ascii_case(name));
        self.headers.push((name.into(), value.into()));
        self
    }

    /// For a server with a certificate it signed itself, when the user asked for that.
    pub fn any_certificate(mut self, on: bool) -> Self {
        self.any_certificate = on;
        self
    }

    /// What an answer says went wrong, without the user's keys.
    pub fn complaint(&self, body: &Value) -> String {
        complaint(body, &self.secrets)
    }

    /// For a server on the user's own network.
    pub fn allow_http(mut self) -> Self {
        self.http = true;
        self
    }

    fn request(&self, method: Method, url: &str) -> web::Request {
        let mut request = web::Request::new(method, url).limit(16 * 1024 * 1024);
        request.headers = self.headers.clone();
        request.allow_http = self.http;
        request
    }

    pub async fn get(&self, url: &str) -> Result<Value, Fault> {
        answer(read(|| self.request(Method::GET, url), self.any_certificate).await?, &self.secrets)
    }

    /// An answer that is not JSON.
    pub async fn text(&self, url: &str) -> Result<String, Fault> {
        let reply = read(|| self.request(Method::GET, url), self.any_certificate).await?;
        if reply.ok() {
            return Ok(reply.text());
        }
        answer(reply, &self.secrets).map(|_| String::new())
    }

    /// A question that is asked with POST and changes nothing.
    pub async fn ask(&self, url: &str, body: &Value) -> Result<Value, Fault> {
        let request = || self.request(Method::POST, url).body(web::Body::Json(body.clone()));
        answer(read(request, self.any_certificate).await?, &self.secrets)
    }

    /// A change.
    pub async fn send(&self, method: Method, url: &str, body: Option<Value>) -> Result<Value, Fault> {
        let body = body.map_or(web::Body::Empty, web::Body::Json);
        answer(write(self.request(method, url).body(body), self.any_certificate).await?, &self.secrets)
    }

    /// Several reads at the same time, in the order of `urls`.
    pub async fn gets(&self, urls: Vec<String>) -> Vec<Result<Value, Fault>> {
        let job = |url: String| {
            let service = self.clone();
            async move { service.get(&url).await }
        };
        all(urls.into_iter().map(job).collect()).await
    }
}

/// A setting without spaces around it.
pub fn pref(payload: &Value, name: &str) -> String {
    text(&payload["preferences"], name).trim().to_owned()
}

/// A key from the settings that can be sent in a header, or what to do about it.
pub fn secret(payload: &Value, name: &str, title: &str, message: &str, link: Option<(&str, &str)>) -> Result<String, Fault> {
    let value = pref(payload, name);
    if value.is_empty() {
        return Err(Fault::setup(title, message, link));
    }
    if value.len() > 4096 || !value.bytes().all(|b| b.is_ascii_graphic()) {
        let odd = "What is saved in the extension settings has spaces or characters that cannot be part of a key. Paste the key again.";
        return Err(Fault::setup(title, odd, link));
    }
    Ok(value)
}

/// The address of a server the user typed: scheme, host and path, without a slash at the end.
pub fn base_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let url = url::Url::parse(&raw).ok()?;
    let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    (plain && matches!(url.scheme(), "https" | "http") && url.host_str().is_some()).then(|| url.as_str().trim_end_matches('/').to_owned())
}

/// Text on the clipboard, or nothing.
pub async fn clipboard(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.unwrap_or_default();
    reply.as_str().or(reply["text"].as_str()).unwrap_or_default().to_owned()
}

/// The rows saved on this computer under `store`.
pub async fn saved(ctx: &ExtensionContext, store: &str) -> Result<Vec<Value>, String> {
    Ok(array(&sdk::read_store(ctx, store).await?["rows"]).to_vec())
}

/// Changes the rows saved under `store`. An error leaves them as they were.
pub async fn change(
    ctx: &ExtensionContext,
    store: &str,
    edit: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let edit = move |saved: &mut Value| {
        let mut rows = array(&saved["rows"]).to_vec();
        edit(&mut rows)?;
        saved["rows"] = Value::Array(rows);
        Ok(())
    };
    sdk::update_store(ctx, store, edit).await.map(drop)
}

/// The row with this id.
pub fn found<'a>(rows: &'a [Value], id: &str) -> Option<&'a Value> {
    rows.iter().find(|row| row["id"] == id)
}

/// The list at `pointer` in an answer, which has to be there.
pub fn listed(body: &Value, pointer: &str) -> Result<Vec<Value>, Fault> {
    body.pointer(pointer).and_then(Value::as_array).cloned().ok_or_else(|| "The service sent an answer this extension does not understand".into())
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// List properties of a screen whose further pages are fetched when the user scrolls.
pub fn paged(placeholder: &str, screen: &Value) -> Value {
    json!({"searchBarPlaceholder": placeholder, "pagination": {"hasMore": !screen["more"].is_null()}})
}

/// The same for a screen with `server` set.
pub fn searched(placeholder: &str, screen: &Value) -> Value {
    let mut props = paged(placeholder, screen);
    props["__hasServerSearch"] = json!(true);
    props["filtering"] = json!(false);
    props
}

/// `1 story`, `2 stories`
pub fn count(n: usize, thing: &str) -> String {
    match thing.strip_suffix('y') {
        _ if n == 1 => format!("1 {thing}"),
        Some(stem) => format!("{n} {stem}ies"),
        None => format!("{n} {thing}s"),
    }
}

/// Untrusted text in markdown, with its line breaks.
pub fn prose(raw: &str) -> String {
    ui::escape_markdown(raw).replace('\n', "  \n")
}

/// Markdown somebody else wrote: formatting stays, HTML goes, and pictures and links that do not
/// lead to a web page become plain links or text, so that showing it loads nothing.
pub fn markup(raw: &str) -> String {
    static NOTE: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static PICTURE: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    // The patterns are constant and compiled by a test.
    let note = NOTE.get_or_init(|| Regex::new(r"(?s)<!--.*?(?:-->|$)").expect("constant pattern"));
    let tag = TAG.get_or_init(|| Regex::new(r"</?[a-zA-Z][\w-]*(?:\s[^<>]*)?/?>").expect("constant pattern"));
    let picture = PICTURE.get_or_init(|| Regex::new(r"!+\[").expect("constant pattern"));
    let link = LINK.get_or_init(|| Regex::new(r"\]\(\s*<?([^)\s>]*)[^)]*\)").expect("constant pattern"));
    let text = note.replace_all(raw, "");
    let text = tag.replace_all(&text, "");
    let text = picture.replace_all(&text, "[");
    let text = link.replace_all(&text, |found: &regex::Captures| match web::safe_link(&found[1]) {
        Some(url) => format!("]({url})"),
        None => "]".into(),
    });
    ui::bounded(text.trim(), 200_000)
}

/// The start of a text, enough to find it by.
pub fn short(raw: &str) -> String {
    ui::clean_line(raw, 200)
}

/// A color of a service, if it is one.
pub fn hex(raw: &Value) -> Option<&str> {
    raw.as_str().filter(|c| c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn when(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw).ok().map(|t| t.with_timezone(&Utc))
}

pub fn stamp(raw: &str) -> String {
    when(raw).map_or_else(String::new, |t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string())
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

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// The app draws only some of the built-in icons. The others are characters here.
pub fn icon(name: &str, tint: &str) -> Value {
    let glyph = match name {
        "info" => "ℹ",
        "box" => "▱",
        "arrow-clockwise" => "↻",
        "x-mark-circle" => "×",
        "minus-circle" => "−",
        "exclamation-mark" => "！",
        "play" => "▶",
        "pause" => "‖",
        "dot" | "circle-filled" => "●",
        "check" | "check-circle" => "✓",
        "check-list" => "☑",
        "list" | "text" | "bullet-points" => "☰",
        "book" | "receipt" => "▤",
        "key" => "⚿",
        "light-bulb" => "☼",
        "speech-bubble" => "❝",
        "phone" => "☎",
        "hashtag" => "№",
        "pin" => "⌖",
        "pencil" => "✎",
        "credit-card" => "▭",
        "building" => "▥",
        "bullseye" => "◎",
        _ => return json!({"source": format!("raycast-{name}"), "tintColor": tint}),
    };
    json!({"source": glyph, "tintColor": tint})
}

pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self { id: "", title: "", subtitle: "", icon: Value::Null, accessories: vec![], keywords: vec![], actions: vec![] }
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
        if !self.keywords.is_empty() {
            item["props"]["keywords"] = json!(self.keywords);
        }
        item
    }
}

/// `rows` in a list, or the reason why there are none.
pub fn rows_or(mut rows: Vec<Value>, title: &str, message: &str, actions: &[String]) -> Vec<Value> {
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", title, message, actions));
    }
    rows
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

fn labels(prefix: &str, rows: &[(&str, String)]) -> Vec<Value> {
    rows.iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| {
            let value = ui::clean_line(value, 1000);
            ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": value}), vec![])
        })
        .collect()
}

/// A Detail with label rows at its side. Empty values are left out.
pub fn detail(markdown: &str, rows: &[(&str, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    if rows.iter().any(|(_, v)| !v.is_empty()) {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), labels("Detail.Metadata", rows));
    }
    root
}

/// Runs `jobs` with at most six at a time and keeps their order.
pub async fn all<T, F>(jobs: Vec<F>) -> Vec<Result<T, Fault>>
where
    T: Send + 'static,
    F: Future<Output = Result<T, Fault>> + Send + 'static,
{
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(6));
    let mut results: Vec<Result<T, Fault>> = jobs.iter().map(|_| Err("The request was interrupted".into())).collect();
    let mut set = tokio::task::JoinSet::new();
    for (index, job) in jobs.into_iter().enumerate() {
        let gate = gate.clone();
        set.spawn(async move {
            let _permit = gate.acquire_owned().await;
            (index, job.await)
        });
    }
    while let Some(done) = set.join_next().await {
        if let Ok((index, result)) = done {
            results[index] = result;
        }
    }
    results
}

/// Options of a picker whose field shows the chosen values as they are: the names, made unique.
pub fn unique_names(options: &[(String, String)]) -> Vec<(String, String)> {
    let mut taken = std::collections::HashSet::new();
    options
        .iter()
        .map(|(id, name)| {
            let name = if name.is_empty() { "Untitled" } else { name };
            let mut label = name.to_owned();
            let mut n = 2;
            while !taken.insert(label.clone()) {
                label = format!("{name} ({n})");
                n += 1;
            }
            (id.clone(), label)
        })
        .collect()
}

/// A tag field. The user sees names; `picked` turns them back into ids.
pub fn tag_field(id: &str, title: &str, screen: &Value, options: &[(String, String)], chosen: &[String]) -> Value {
    let named = unique_names(options);
    let default: Vec<&String> = named.iter().filter(|(id, _)| chosen.contains(id)).map(|(_, name)| name).collect();
    let options: Vec<Value> = named.iter().map(|(_, name)| json!([name, name])).collect();
    field("TagPicker", id, title, screen, json!(default), json!({"options": options}))
}

pub fn picked(payload: &Value, id: &str, options: &[(String, String)]) -> Vec<String> {
    let names = array(&payload["formValues"][id]);
    unique_names(options).into_iter().filter(|(_, name)| names.iter().any(|n| n == name)).map(|(id, _)| id).collect()
}

/// Pairs of `id` and `name` from rows of a service.
pub fn pairs(rows: &Value, name: &str) -> Vec<(String, String)> {
    array(rows).iter().map(|r| (id(&r["id"]), short(text(r, name)))).filter(|(id, _)| !id.is_empty()).collect()
}

/// What the user typed into a form field, trimmed.
pub fn entry<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

/// An id inside a path. A colon is allowed there, and Everhour has it in its ids.
pub fn part(id: &str) -> String {
    sdk::encode_component(id).replace("%3A", ":")
}

/// A list to choose one of `screen["options"]` from. The choice comes back as the verb `pick`
/// with its `id` and `name`.
pub fn pick_page(screen: &Value, view: &mut View) -> Page {
    let mut rows = vec![];
    for (index, option) in array(&screen["options"]).iter().enumerate() {
        let chosen = option["on"] == true || !screen["current"].is_null() && option["id"] == screen["current"];
        let name = short(text(option, "name"));
        rows.push(
            Row {
                id: &format!("option-{index}"),
                title: &name,
                icon: hex(&option["color"]).map_or_else(|| icon("dot", "secondarytext"), |color| icon("dot", color)),
                accessories: if chosen { vec![tag("Now", "green")] } else { vec![] },
                actions: vec![view.action("Choose", "pick", json!({"id": option["id"], "name": name}))],
                ..Row::default()
            }
            .build(),
        );
    }
    Page::new(text(screen, "title"), list(rows_or(rows, "Nothing to Choose From", "The service offers no other value.", &[]), json!({"searchBarPlaceholder": "Search"})))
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

/// A dropdown whose choice is kept in `screen[key]`.
pub fn choice(view: &mut View, tooltip: &str, key: &str, selected: &str, reload: bool, options: &[(&str, &str)]) -> Value {
    let mut node = view.dropdown(tooltip, selected, "", options.iter().copied());
    let id = view.callback(if reload { "set-load" } else { "set" }, json!({"key": key}));
    node["props"]["actionId"] = json!(id);
    node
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

/// A date with an optional time, typed by hand.
pub fn date_field(id: &str, title: &str, screen: &Value, value: &str) -> Value {
    field("DatePicker", id, title, screen, json!(value), json!({"placeholder": crate::time::DAY_HINT}))
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Keeps what was typed, except secrets, for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| {
            let name = name.to_lowercase();
            !["secret", "password", "apikey"].iter().any(|word| name.contains(word))
        });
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

/// Requests to servers whose certificate nobody vouches for, which the shared client refuses.
mod transport {
    use reqwest::{redirect, Client};
    use std::{sync::OnceLock, time::Duration};
    use tezbar_port_kit::web::{Body, Reply, Request};

    pub async fn send(request: Request, any_certificate: bool) -> Result<Reply, String> {
        // Tests send everything to a local server, which only the shared client knows.
        if !any_certificate || cfg!(feature = "fixture-network") {
            return request.send().await;
        }
        static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
        let client = CLIENT.get_or_init(|| {
            Client::builder()
                .redirect(redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .danger_accept_invalid_certs(true)
                .user_agent("Tezbar-Extension/0.1")
                .build()
                .ok()
        });
        let client = client.as_ref().ok_or("Could not start the HTTP client")?;
        let mut builder = client.request(request.method, request.url).timeout(request.timeout);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Body::Json(value) = &request.body {
            builder = builder.json(value);
        }
        // The error itself is not shown: it contains the address.
        let mut response = builder.send().await.map_err(|error| if error.is_timeout() { "The service took too long to answer" } else { "Could not reach the service. Check your connection." })?;
        let (status, headers) = (response.status().as_u16(), response.headers().clone());
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while reading the response")? {
            if body.len() + chunk.len() > request.limit {
                return Err("The service response is too large".into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply { status, headers, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_markdown_loads_nothing() {
        let raw = "**Hi** <!-- note --><img src=x>![p](https://a.b/x.png) [run](javascript:alert(1)) [ok](https://a.b \"t\")\n\n1 < 2 \u{1F600}<!-- open";
        assert_eq!(markup(raw), "**Hi** [p](https://a.b/x.png) [run]) [ok](https://a.b/)\n\n1 < 2 \u{1F600}");
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x", "tokenSecret": "s3", "apiKey": "s3", "password": "s3"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn local_search_needs_every_word_and_pages() {
        let rows: Vec<Value> = (0..250).map(|n| json!({"n": format!("Анна {n}")})).collect();
        let mut screen = json!({"local": true, "rows": rows});
        let words = |row: &Value| text(row, "n").to_owned();
        assert_eq!((matching(&screen, words).0.len(), matching(&screen, words).1), (ROWS, true));
        screen["shown"] = json!(300);
        assert_eq!((matching(&screen, words).0.len(), matching(&screen, words).1), (250, false));
        screen["query"] = json!("24 анна");
        assert_eq!(matching(&screen, words).0.len(), 13);
        screen["query"] = json!("24 \u{1F600}");
        assert!(matching(&screen, words).0.is_empty());
    }

    #[test]
    fn tags_are_shown_by_name_and_sent_by_id() {
        let options: Vec<(String, String)> = [("1", "Дом"), ("2", "Дом"), ("3", "")].map(|(a, b)| (a.into(), b.into())).into();
        let node = tag_field("tags", "Tags", &json!({}), &options, &["2".into()]);
        assert_eq!(node["props"]["defaultValue"], json!(["Дом (2)"]));
        let payload = json!({"formValues": {"tags": ["Дом (2)", "Untitled", "gone"]}});
        assert_eq!(picked(&payload, "tags", &options), ["2", "3"]);
    }

    #[test]
    fn service_messages_are_shown_without_keys() {
        assert_eq!(complaint(&json!({"message": "Key abc\nis bad"}), &["abc".into(), String::new()]), "Key [hidden] is bad");
        assert_eq!(complaint(&json!({"error": {"message": "No"}}), &[]), "No");
        assert_eq!(complaint(&json!({"errorMessages": [], "errors": {"timeLogged": "No such field"}}), &[]), "No such field");
        assert_eq!(complaint(&json!([1]), &[]), "");
    }

    #[test]
    fn typed_addresses_are_checked() {
        let given = |raw| base_url(raw).unwrap_or_default();
        assert_eq!(given(" my.atlassian.net "), "https://my.atlassian.net");
        assert_eq!(given("http://10.0.0.5:8080/redmine/"), "http://10.0.0.5:8080/redmine");
        for bad in ["", "https://u:p@a.b", "a.b?x=1", "a.b#x", "ftp://a.b", "a b"] {
            assert_eq!(given(bad), "", "{bad}");
        }
    }

    #[test]
    fn odd_keys_are_explained() {
        let given = |key: &str| secret(&json!({"preferences": {"token": key}}), "token", "T", "Add it", None);
        assert_eq!(given(" abc "), Ok("abc".into()));
        assert_eq!(given("").unwrap_err().message, "Add it");
        assert!(given("ключ").unwrap_err().message.contains("Paste the key again"));
    }

    #[test]
    fn colors_are_checked() {
        assert_eq!(hex(&json!("#ж1234")), None);
        assert_eq!(hex(&json!("#12345g")), None);
        assert_eq!(hex(&json!("#8fd3C7")), Some("#8fd3C7"));
    }
}
