//! What the ten extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use chrono::{DateTime, Local, Utc};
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
    /// The HTTP status behind it, or 0.
    pub status: u16,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// Where to get what is missing: label and address.
    pub link: Option<(String, String)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, status: 0, settings: false, link: None }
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
            status: 0,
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
    /// Go back to the first screen, refresh it and show a success message there.
    Home(String, String),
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
                stack.pop();
            }
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Home(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.truncate(1);
            }
            load(app, ctx, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

fn shown(screen: &Value) -> usize {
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

/// A required setting. An empty one is a problem that names it.
pub fn setting(preferences: &Value, name: &str, title: &str, hint: &str) -> Result<String, Fault> {
    match text(preferences, name).trim() {
        "" => Err(Fault::setup(&format!("{title} Needed"), format!("{hint} Enter it in the extension settings."), None)),
        value => Ok(value.to_owned()),
    }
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
pub async fn read(request: impl Fn() -> web::Request) -> Result<web::Reply, String> {
    let reply = request().send().await?;
    if !matches!(reply.status, 429 | 502 | 503 | 504) {
        return Ok(reply);
    }
    let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
    if asked.is_some_and(|seconds| seconds > 2) {
        return Ok(reply);
    }
    let wait = if cfg!(feature = "fixture-network") { 20 } else { asked.map_or(300, |s| s * 1000).max(300) };
    tokio::time::sleep(Duration::from_millis(wait)).await;
    request().send().await
}

/// A change. It is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request) -> Result<web::Reply, String> {
    request.send().await.map_err(|error| {
        format!("{error} The change may still have gone through; refresh and look before trying again.")
    })
}

/// What the service says went wrong, without the user's keys.
fn complaint(body: &Value, secrets: &[&str]) -> String {
    let said = [&body["message"], &body["error_description"], &body["error"], &body["error"]["message"], &body["errors"][0]["message"],
                &body["errors"][0]["detail"], &body["messages"][0]]
        .into_iter()
        .find_map(|v| v.as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or_default();
    let mut line = ui::clean_line(said, 300);
    for secret in secrets.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        line = line.replace(secret, "[hidden]");
    }
    line
}

/// The JSON of an answer. An empty body is `null`.
pub fn answer(reply: web::Reply, secrets: &[&str]) -> Result<Value, Fault> {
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

/// The list at `pointer` in an answer, which has to be there.
pub fn listed(body: &Value, pointer: &str) -> Result<Vec<Value>, Fault> {
    body.pointer(pointer).and_then(Value::as_array).cloned().ok_or_else(|| "The service sent an answer this extension does not understand".into())
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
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

/// The page to fetch: the one in `more` while appending, else the first.
pub fn page_number(screen: &Value) -> u64 {
    if screen["appending"] == true { screen["more"].as_u64().unwrap_or(1) } else { 1 }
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

/// Any JSON value as text: lists are joined, other nested values stay JSON.
pub fn readable(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => ui::bounded(s, 20_000),
        Value::Array(rows) if rows.iter().all(|r| !r.is_array() && !r.is_object()) => {
            rows.iter().map(show).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
        }
        Value::Array(_) | Value::Object(_) => ui::bounded(&value.to_string(), 20_000),
        _ => show(value),
    }
}

/// Untrusted text in markdown, with its line breaks.
pub fn prose(raw: &str) -> String {
    ui::escape_markdown(raw).replace('\n', "  \n")
}

/// Questions and answers, one heading each.
pub fn answers(pairs: &[(String, String)]) -> String {
    let part = |(question, answer): &(String, String)| {
        let question = if question.is_empty() { "Untitled question" } else { question };
        let answer = if answer.trim().is_empty() { "*No answer*".to_owned() } else { prose(answer) };
        format!("### {}\n\n{answer}", ui::escape_markdown(&ui::clean_line(question, 500)))
    };
    pairs.iter().map(part).collect::<Vec<_>>().join("\n\n")
}

/// The start of a text, enough to find it by.
pub fn short(raw: &str) -> String {
    ui::clean_line(raw, 200)
}

pub fn is_email(raw: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "?&#%\"<>\\/:;,()[]`|^{}".contains(c);
    let host = raw.split_once('@').filter(|(name, _)| !name.is_empty()).map(|(_, host)| host);
    let host = host.is_some_and(|h| !h.contains('@') && !h.starts_with('.') && !h.ends_with('.') && h.contains('.'));
    host && raw.len() < 255 && !raw.contains(odd)
}

/// `company` from `company`, `company.service.com` or a full address.
pub fn subdomain(raw: &str, service: &str) -> Option<String> {
    let host = raw.trim().trim_start_matches("https://").trim_start_matches("http://");
    let host = host.split('/').next()?.to_lowercase();
    let name = host.strip_suffix(service).and_then(|s| s.strip_suffix('.')).unwrap_or(&host);
    let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    valid.then(|| name.to_owned())
}

/// The nearest color of the app for a color name of a service.
pub fn tint(color: &str) -> &'static str {
    match color.trim().to_lowercase().as_str() {
        "red" | "rose" => "red",
        "orange" | "amber" => "orange",
        "yellow" => "yellow",
        "green" | "lime" | "emerald" | "teal" | "turquoise" => "green",
        "blue" | "cyan" | "sky" | "indigo" => "blue",
        "purple" | "violet" => "purple",
        "pink" | "fuchsia" => "magenta",
        _ => "SecondaryText",
    }
}

/// `a=1&b=2` for an address.
pub fn query(pairs: &[(&str, &str)]) -> String {
    let encode = sdk::encode_form_query;
    pairs.iter().map(|(name, value)| format!("{}={}", encode(name), encode(value))).collect::<Vec<_>>().join("&")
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

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: &[(&str, String)]) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), labels(prefix, rows));
    item["children"] = json!([panel]);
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn any_value_can_be_read() {
        assert_eq!(readable(&json!(["a", 2, null, true])), "a, 2, Yes");
        assert_eq!(readable(&json!([{"a": 1}])), "[{\"a\":1}]");
        assert_eq!(readable(&Value::Null), "");
        let shown = answers(&[("Name\n# x".into(), "# Анна\nB".into()), (String::new(), " ".into())]);
        assert!(shown.starts_with("### Name \\# x\n\n\\# Анна  \nB\n\n### Untitled question\n\n*No answer*"), "{shown}");
        assert_eq!(query(&[("filter[a]", "1 2"), ("b", "ж&")]), "filter%5Ba%5D=1+2&b=%D0%B6%26");
    }

    #[test]
    fn companies_are_found_in_any_form_of_the_address() {
        for raw in ["acme-1", " ACME-1 ", "acme-1.example.com", "https://acme-1.example.com/home/"] {
            assert_eq!(subdomain(raw, "example.com").as_deref(), Some("acme-1"), "{raw}");
        }
        for bad in ["", "a b", "evil.example", "acme@evil", "компания", "example.com", ".example.com"] {
            assert_eq!(subdomain(bad, "example.com"), None, "{bad}");
        }
    }

    #[test]
    fn email_addresses_carry_nothing_else() {
        assert!(is_email("anna@example.com"));
        for bad in ["", "anna", "a@b.c?bcc=x@y.z", "a@b.c,d@e.f", "a b@c.d", "a@b@c.d", "@b.c", "a@.c"] {
            assert!(!is_email(bad), "{bad}");
        }
    }

    #[test]
    fn service_messages_are_shown_without_keys() {
        assert_eq!(complaint(&json!({"message": "Key abc\nis bad"}), &["abc", ""]), "Key [hidden] is bad");
        assert_eq!(complaint(&json!({"error": {"message": "No"}}), &[]), "No");
        assert_eq!(complaint(&json!([1]), &[]), "");
    }

    #[test]
    fn pages_are_appended_only_when_asked() {
        let mut screen = json!({"rows": [1], "appending": true});
        collect(&mut screen, vec![json!(2)]);
        assert_eq!(screen["rows"], json!([1, 2]));
        screen["appending"] = json!(false);
        collect(&mut screen, vec![json!(3)]);
        assert_eq!(screen["rows"], json!([3]));
    }
}