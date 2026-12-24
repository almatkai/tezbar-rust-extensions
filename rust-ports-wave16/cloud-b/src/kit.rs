//! What the extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back, searching or changing a filter costs no request.
//! Lists search and page their own rows: the app filters only the rows it was given.
use chrono::{DateTime, Local, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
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
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, link: None }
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

    pub fn setup(title: &str, message: impl Into<String>, link: Option<(&str, &str)>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            settings: true,
            link: link.map(|(label, url)| (label.into(), url.into())),
        }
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
    /// Fetch again and show a success message.
    Changed(String, String),
    Push(Value),
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String, String),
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
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> Page;
    /// Whether the search text of this screen goes to a service.
    fn searches(&self, _screen: &Value) -> bool {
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

/// Tells `App::load` why it is called.
fn mark(state: &mut Value, reason: &str, on: bool) {
    let mut screen = top(state);
    screen[reason] = json!(on);
    put(state, screen);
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

fn fault_page(app_page: &Value, searches: bool, view: &mut View) -> Page {
    let fault = &app_page["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    // The search text goes on reaching the service, so that a refused search can be corrected.
    let props = if searches {
        json!({"__hasServerSearch": true, "filtering": false, "searchText": text(app_page, "query")})
    } else {
        json!({})
    };
    let root = list(vec![ui::empty("List.EmptyView", title, message, &ids)], props);
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page: Page = if screen["fault"].is_object() {
        fault_page(&screen, app.searches(&screen), &mut view)
    } else {
        app.draw(&screen, &mut view)
    };
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, &page.title, page.root);
    reply["refreshMs"] = json!(page.poll);
    state["polls"] = json!(page.poll.is_some());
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
        // The app asks at one fixed interval for every screen of the command.
        "extension:refresh-session" if state["polls"] != true => return Ok(sdk::unchanged()),
        "extension:refresh-session" => {
            // What is on screen is better than an error nobody asked for.
            let before = state.clone();
            let mut screen = top(state);
            screen["auto"] = json!(true);
            put(state, screen);
            load(app, ctx, state).await;
            let mut screen = top(state);
            if let Some(screen) = screen.as_object_mut() {
                screen.remove("auto");
            }
            let same = screen == top(&before);
            if same || screen["fault"].is_object() {
                *state = before;
                return Ok(sdk::unchanged());
            }
            put(state, screen);
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 4000));
            screen["pages"] = json!(0);
            let fetch = app.searches(&screen);
            put(state, screen);
            if fetch {
                // The app cancels this call when more is typed.
                tokio::time::sleep(Duration::from_millis(250)).await;
                mark(state, "typing", true);
                load(app, ctx, state).await;
                mark(state, "typing", false);
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            screen["pages"] = json!(screen["pages"].as_u64().unwrap_or(0).saturating_add(1));
            if screen["more"] == true {
                screen["appending"] = json!(true);
                if let Err(fault) = app.load(ctx, &mut screen).await {
                    return Ok(ui::toast("Could Not Load More", &fault.message, false));
                }
                screen["appending"] = json!(false);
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
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Done(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            // A form at the bottom starts afresh, so that the same thing is not sent twice.
            let mut screen = top(state);
            screen["values"] = Value::Null;
            put(state, screen);
            load(app, ctx, state).await;
            state["stale"] = json!(true);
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

/// What went wrong, in the words of the service. Errors come as a text, as a list, or by field.
pub fn complaint(body: &Value) -> String {
    const SAYS: [&str; 7] = ["message", "detail", "error", "errors", "details", "suggestion", "requiredPermissions"];
    fn gather(value: &Value, label: &str, depth: u8, parts: &mut Vec<String>) {
        if depth > 4 || parts.len() > 5 {
            return;
        }
        match value {
            Value::Array(list) => list.iter().for_each(|v| gather(v, label, depth + 1, parts)),
            Value::Object(fields) => {
                let known = SAYS.iter().any(|name| fields.get(*name).is_some_and(|v| !v.is_null()));
                if known {
                    let label = fields.get("field").and_then(Value::as_str).unwrap_or(label);
                    SAYS.iter().filter_map(|name| fields.get(*name)).for_each(|v| gather(v, label, depth + 1, parts));
                } else {
                    for (name, v) in fields {
                        gather(v, if name == "non_field_errors" { "" } else { name }, depth + 1, parts);
                    }
                }
            }
            other => {
                let said = show(other);
                if !said.is_empty() && !parts.iter().any(|p| p.contains(&said)) {
                    parts.push(if label.is_empty() { said } else { format!("{label}: {said}") });
                }
            }
        }
    }
    let mut parts = vec![];
    gather(body, "", 0, &mut parts);
    ui::clean_line(&parts.join(" "), 600)
}

/// One service: where it is and who asks.
#[derive(Clone)]
pub struct Api {
    /// Without a slash at its end.
    pub base: String,
    headers: Vec<(&'static str, String)>,
    /// What a message must never repeat.
    hidden: Vec<String>,
    /// The user entered the address, so it may be the thing that is wrong.
    own: bool,
}

impl Api {
    pub fn new(base: impl Into<String>) -> Self {
        Self { base: base.into(), headers: vec![], hidden: vec![], own: false }
    }

    /// A server the user entered. Only there `http://` is accepted.
    pub fn at(base: impl Into<String>) -> Self {
        Self { own: true, ..Self::new(base) }
    }

    pub fn with(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// A header with a key in it. `scheme` is what goes before the key, such as `Bearer `.
    pub fn signed(self, name: &'static str, scheme: &str, key: &str) -> Self {
        self.with(name, &format!("{scheme}{key}")).hiding(key)
    }

    pub fn hiding(mut self, secret: &str) -> Self {
        if secret.len() > 3 {
            self.hidden.push(secret.into());
        }
        self
    }

    pub fn request(&self, method: Method, path: &str) -> web::Request {
        let mut request = web::Request::new(method, format!("{}{path}", self.base));
        if !self.headers.iter().any(|(name, _)| *name == "Accept") {
            request = request.header("Accept", "application/json");
        }
        for (name, value) in &self.headers {
            request = request.header(name, value.as_str());
        }
        if self.own { request.allow_http() } else { request }
    }

    pub fn censored(&self, said: &str) -> String {
        self.hidden.iter().fold(said.to_owned(), |said, secret| said.replace(secret, "…"))
    }

    /// A failed answer as something to act on.
    pub fn accepted(&self, reply: web::Reply) -> Result<web::Reply, Fault> {
        if reply.ok() {
            return Ok(reply);
        }
        let status = reply.status;
        let why = self.censored(&reply.json().map(|body| complaint(&body)).unwrap_or_default());
        let general = reply.success().err().unwrap_or_default();
        let address = "Check the address in the extension settings.";
        Err(match status {
            401 | 403 => Fault::setup("Access Refused", format!("{general} {why}").trim(), None),
            300..=399 if self.own => Fault::setup("Redirected", format!("The server sends requests elsewhere. {address}"), None),
            404 if self.own && why.is_empty() => Fault::setup("Not Found", format!("{general}. {address}"), None),
            _ if why.is_empty() => general.into(),
            429 | 500..=599 => format!("{general} {why}").into(),
            _ => why.into(),
        })
    }

    pub fn json(&self, reply: &web::Reply) -> Result<Value, Fault> {
        reply.json().map_err(|error| match self.own {
            true => Fault::setup("Unexpected Answer", "This does not look like the right server. Check the address in the extension settings.", None),
            false => error.into(),
        })
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        let reply = read(|| self.request(Method::GET, path)).await?;
        self.json(&self.accepted(reply)?)
    }

    /// A change. It is sent once. Without an answer nobody knows whether it happened.
    pub async fn send_once(&self, method: Method, path: &str, body: web::Body) -> Result<web::Reply, Fault> {
        let sent = self.request(method, path).body(body).timeout(30).send().await;
        sent.map_err(|error| format!("{error} The change may still have gone through; refresh and look before trying again.").into())
    }

    pub async fn write(&self, method: Method, path: &str, body: web::Body) -> Result<web::Reply, Fault> {
        self.accepted(self.send_once(method, path, body).await?)
    }
}

/// A read. Rate limits and server trouble are waited out twice; use it for reads only.
pub async fn read(request: impl Fn() -> web::Request) -> Result<web::Reply, String> {
    let mut wait = if cfg!(feature = "fixture-network") { 20 } else { 500 };
    for _ in 0..2 {
        let reply = request().send().await?;
        if !matches!(reply.status, 429 | 502 | 503 | 504) {
            return Ok(reply);
        }
        let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
        if asked.is_some_and(|seconds| seconds > 5) {
            return Ok(reply);
        }
        tokio::time::sleep(Duration::from_millis(asked.map_or(wait, |s| (s * 1000).max(wait)))).await;
        wait *= 3;
    }
    request().send().await
}

/// A required setting. It goes into a request header, which takes visible ASCII only.
pub fn setting(preferences: &Value, name: &str, label: &str, link: Option<(&str, &str)>) -> Result<String, Fault> {
    let value = text(preferences, name).trim();
    if value.is_empty() {
        return Err(Fault::setup(&format!("{label} Needed"), format!("Enter your {label} in the extension settings."), link));
    }
    if !sendable(value) {
        return Err(Fault::setup(&format!("Check the {label}"), format!("The {label} contains characters that cannot be sent."), link));
    }
    Ok(value.to_owned())
}

pub fn sendable(value: &str) -> bool {
    value.chars().all(|c| c.is_ascii_graphic() || c == ' ')
}

/// The address of a server the user entered, without a slash at its end.
pub fn server(preferences: &Value, name: &str, label: &str) -> Result<String, Fault> {
    let raw = setting(preferences, name, label, None)?;
    server_address(&raw).map_err(|why| Fault::setup(&format!("Check the {label}"), format!("{why}."), None))
}

fn server_address(raw: &str) -> Result<String, &'static str> {
    let url = url::Url::parse(raw.trim()).map_err(|_| "Enter a full address, such as https://example.com")?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err("Enter a full address, such as https://example.com");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave user names and passwords out of the address");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Leave out everything after ? or #");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// One part of a path. Dots alone would lead elsewhere.
pub fn part(raw: &str) -> Result<String, Fault> {
    if raw.is_empty() || raw.chars().all(|c| c == '.') {
        return Err("This item has no usable name or number".into());
    }
    Ok(sdk::encode_component(raw))
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Moves a part out of an answer, which may have any shape. `at` is a JSON pointer.
pub fn take(body: &mut Value, at: &str) -> Value {
    body.pointer_mut(at).map(Value::take).unwrap_or_default()
}

/// The rows of an answer, or a complaint if there are none where they belong.
pub fn rows(body: &mut Value, at: &str, missing: &str) -> Result<Vec<Value>, Fault> {
    match take(body, at) {
        Value::Array(rows) => Ok(rows),
        _ => Err(missing.into()),
    }
}

/// Adds the next page to the rows of a screen, or replaces them.
pub fn keep(screen: &mut Value, mut new: Vec<Value>) {
    let appending = screen["appending"] == true;
    match screen["rows"].as_array_mut().filter(|_| appending) {
        Some(rows) => rows.append(&mut new),
        None => screen["rows"] = Value::Array(new),
    }
}

/// Any JSON scalar as text.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 1000),
        Value::Bool(true) => "Yes".into(),
        Value::Bool(false) => "No".into(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// `in_progress` as "In progress".
pub fn words(raw: &str) -> String {
    let line = ui::clean_line(&raw.replace(['_', '-'], " "), 300);
    let mut chars = line.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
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
        "arrow-clockwise" => "↻",
        "arrow-right" => "→",
        "binoculars" | "magnifying-glass" | "search-page" => "⌕",
        "box" => "▣",
        "bullseye" | "network" => "◎",
        "computer-chip" => "▦",
        "hammer" => "⚒",
        "image" => "▧",
        "key" => "⚿",
        "list" => "☰",
        "message" => "✉",
        "rocket" => "▲",
        "tag" => "◈",
        "two-people" => "♙",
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

/// The rows of a list that match the search text, as many as have been scrolled to.
pub struct Window<'a> {
    pub rows: Vec<&'a Value>,
    more: bool,
    cut: bool,
    query: String,
}

pub fn window<'a>(screen: &'a Value, rows: impl IntoIterator<Item = &'a Value>, words: impl Fn(&Value) -> String) -> Window<'a> {
    let query = text(screen, "query").to_owned();
    let wanted: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let mut found: Vec<&Value> = rows
        .into_iter()
        .filter(|row| {
            wanted.is_empty() || {
                let words = words(row).to_lowercase();
                wanted.iter().all(|w| words.contains(w))
            }
        })
        .collect();
    let limit = usize::try_from(screen["pages"].as_u64().unwrap_or(0)).unwrap_or(0).saturating_add(1).saturating_mul(ROWS);
    let more = found.len() > limit || screen["more"] == true;
    found.truncate(limit);
    Window { rows: found, more, cut: screen["cut"] == true, query }
}

impl Window<'_> {
    /// A List that leaves searching and paging to this extension.
    pub fn list(&self, placeholder: &str, mut children: Vec<Value>, extra: Value) -> Value {
        if self.cut && !self.more {
            children.push(Row { id: "cut", title: "There are more, but only these were loaded", icon: icon("warning", "yellow"), ..Row::default() }.build());
        }
        let mut root = list(children, json!({
            "__hasServerSearch": true, "filtering": false, "searchText": self.query,
            "searchBarPlaceholder": placeholder, "pagination": {"hasMore": self.more},
        }));
        for (name, value) in extra.as_object().into_iter().flatten() {
            root["props"][name] = value.clone();
        }
        root
    }

    /// What to say when no row is left: nothing there at all, or nothing that matches.
    pub fn nothing(&self, title: &str, message: &str, actions: &[String]) -> Value {
        if self.query.is_empty() {
            ui::empty("List.EmptyView", title, message, actions)
        } else {
            ui::empty("List.EmptyView", "No Matches", "Nothing here matches the search text.", actions)
        }
    }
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

/// Rows under a heading that counts them.
pub fn section(title: &str, count: usize, rows: Vec<Value>) -> Value {
    let mut section = ui::section(title, rows);
    section["props"]["subtitle"] = json!(count.to_string());
    section
}

/// A Detail with label rows at its side. Empty values are left out.
pub fn detail(markdown: &str, rows: &[(&str, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    if rows.iter().any(|(_, v)| !v.is_empty()) {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), labels("Detail.Metadata", rows));
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: &[(&str, String)]) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), labels(prefix, rows));
    item["children"] = json!([panel]);
}

/// Text that is shown exactly as it is, such as a log or a configuration file.
pub fn code(raw: &str, max: usize) -> String {
    let clean = ui::bounded(raw, max);
    let longest = clean.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let cut = if clean.len() < raw.len() && raw.len() > max { "\n\nOnly the first part is shown." } else { "" };
    format!("{fence}\n{clean}\n{fence}{cut}")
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

/// A dropdown. `set` and `set-load` keep the choice in `screen[key]`; the extension handles other verbs.
pub fn choice(view: &mut View, tooltip: &str, key: &str, selected: &str, verb: &str, options: &[(&str, &str)]) -> Value {
    let mut node = view.dropdown(tooltip, selected, "", options.iter().copied());
    let id = view.callback(verb, json!({"key": key}));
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

/// Reads a checkbox.
pub fn ticked(form: &Value, name: &str) -> bool {
    form[name] == true || form[name] == "true"
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Whether a field of this name holds something that must not be shown or kept.
pub fn is_secret(name: &str) -> bool {
    let name: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    ["secret", "pass", "token", "accesskey", "apikey", "privatekey"].iter().any(|s| name.contains(s))
}

/// Keeps what was typed, except secrets, for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !is_secret(name));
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

/// The `next` address of a `Link` header.
pub fn next_link(header: &str) -> Option<String> {
    let entry = header.split(',').find(|part| part.contains("rel=\"next\""))?;
    let address = entry.split_once('<')?.1.split_once('>')?.0;
    url::Url::parse(address).ok().map(String::from)
}

/// Bytes in the unit that suits them.
pub fn size(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes.is_nan() || bytes < 1000.0 {
        return format!("{} B", bytes.max(0.0));
    }
    let (mut value, mut unit) = (bytes / 1000.0, 0);
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_search_can_be_corrected() {
        let screen = json!({"query": "llama", "fault": {"title": "No Answer", "message": "Try later"}});
        let page = fault_page(&screen, true, &mut View::default());
        assert_eq!(page.root["props"], json!({"__hasServerSearch": true, "filtering": false, "searchText": "llama"}));
        assert_eq!(fault_page(&screen, false, &mut View::default()).root["props"], json!({}));
    }

    #[test]
    fn icons_the_app_cannot_draw_are_characters() {
        assert_eq!(icon("arrow-right", "blue"), json!({"source": "→", "tintColor": "blue"}));
        assert_eq!(icon("folder", "red"), json!({"source": "raycast-folder", "tintColor": "red"}));
    }

    #[test]
    fn complaints_are_found_in_every_form() {
        for (body, expected) in [
            (json!("Нет"), "Нет"),
            (json!({"message": "Bad.", "errors": {"name": ["Bad.", "Taken"], "ip": ["No"]}}), "Bad. ip: No name: Taken"),
            (json!({"detail": "Invalid token."}), "Invalid token."),
            (json!({"non_field_errors": ["Exists"], "records": [{"content": ["Malformed"]}]}), "Exists content: Malformed"),
            (json!({"code": "x", "message": "No access", "details": [{"field": "name", "message": "short"}], "requiredPermissions": ["dns:read"]}), "No access name: short dns:read"),
            (json!({"error": {"code": "E", "message": "Too big", "suggestion": "Shrink it"}}), "Too big Shrink it"),
            (json!([null, {}]), ""),
        ] {
            assert_eq!(complaint(&body), expected);
        }
    }

    #[test]
    fn a_refusal_carries_the_words_of_the_service_but_no_key() {
        let api = Api::at("https://a.example").signed("Authorization", "Bearer ", "s3cret");
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.as_bytes().to_vec() };
        let fault = |status, body| api.accepted(reply(status, body)).err().unwrap();
        let refused = fault(401, r#"{"message": "bad key s3cret"}"#);
        assert!(refused.settings && refused.message.ends_with("bad key …"), "{refused:?}");
        assert_eq!(fault(422, r#"{"message": "имя занято"}"#).message, "имя занято");
        assert!(fault(503, "<html>").message.contains("503"));
        assert!(fault(302, "").settings && fault(404, "").settings);
        assert!(api.accepted(reply(204, "")).is_ok());
        assert!(api.json(&reply(200, "<html>")).err().unwrap().settings);
    }

    #[test]
    fn addresses_are_checked() {
        assert_eq!(server_address(" https://a.example/panel/ ").as_deref(), Ok("https://a.example/panel"));
        assert_eq!(server_address("http://10.0.0.2:8080").as_deref(), Ok("http://10.0.0.2:8080"));
        for bad in ["", "a.example", "ftp://a", "https://me:pw@a.example", "https://a.example/?x=1", "привет"] {
            assert!(server_address(bad).is_err(), "{bad}");
        }
        for bad in ["", ".", ".."] {
            assert!(part(bad).is_err());
        }
        assert_eq!(part("a/б").as_deref(), Ok("a%2F%D0%B1"));
    }

    #[test]
    fn code_cannot_escape_its_fence() {
        let shown = code("a\n````\n# not a heading", 1000);
        assert!(shown.starts_with("`````\n") && shown.ends_with("\n`````"), "{shown}");
        assert!(code("аб\u{1F600}в", 5).contains("аб\n"));
        assert!(code("", 5).starts_with("```"));
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x", "tokenSecret": "s3"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn searching_looks_at_every_row_and_pages_the_result() {
        let rows: Vec<Value> = (0..250).map(|n| json!({"name": format!("Сервер {n}")})).collect();
        let name = |row: &Value| text(row, "name").to_owned();
        let first = window(&Value::Null, &rows, name);
        assert_eq!((first.rows.len(), first.more), (100, true));
        let screen = json!({"pages": 2});
        let last = window(&screen, &rows, name);
        assert_eq!((last.rows.len(), last.more), (250, false));
        let screen = json!({"query": "СЕРВЕР 249"});
        let found = window(&screen, &rows, name);
        assert_eq!((found.rows.len(), found.more), (1, false));
        assert_eq!(found.list("", vec![], json!({}))["props"]["searchText"], "СЕРВЕР 249");
    }

    #[test]
    fn an_answer_of_any_shape_is_taken_apart() {
        for mut odd in [json!([]), json!("x"), json!(null), json!({"data": "x"}), json!([[]])] {
            assert!(rows(&mut odd, "/data", "missing").is_err());
            assert_eq!(take(&mut odd, "/0/deploy"), Value::Null);
        }
        let mut screen = json!({"appending": true});
        for _ in 0..2 {
            keep(&mut screen, rows(&mut json!({"data": [1]}), "/data", "").unwrap());
        }
        assert_eq!(screen["rows"], json!([1, 1]));
        screen["appending"] = json!(false);
        keep(&mut screen, vec![]);
        assert_eq!(screen["rows"], json!([]));
    }

    #[test]
    fn small_helpers() {
        assert_eq!((words("in_progress"), words("ждёт-ответа"), words("")), ("In progress".into(), "Ждёт ответа".into(), String::new()));
        assert_eq!(next_link("<https://a.example/?p=1>; rel=\"prev\", <https://a.example/?p=3>; rel=\"next\"").as_deref(), Some("https://a.example/?p=3"));
        for none in ["", "<https://a.example/>; rel=\"prev\"", "rel=\"next\"", "<nonsense>; rel=\"next\""] {
            assert_eq!(next_link(none), None, "{none}");
        }
        let shown = [0.0, 999.0, 1500.0, 999_960.0, 2.5e18, f64::NAN].map(size);
        assert_eq!(shown, ["0 B", "999 B", "1.5 KB", "1.0 MB", "2500.0 PB", "0 B"]);
    }
}
