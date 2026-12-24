//! What the ten extensions share: a stack of screens, search, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
//!
//! The app keeps the text in the search field when another list replaces the one on screen. Every
//! list therefore gets the text sent here: `screen["server"]` screens search with it, the others
//! are filtered in `narrow`, and a screen that was just opened starts without a filter.
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, Utc};
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// Lists stop growing here, so that a view stays small enough for the app.
const MOST_ROWS: usize = 500;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// Where to get what is missing: label and address.
    pub link: Option<Box<(String, String)>>,
    /// The screen where it can be fixed: label and screen.
    pub next: Option<Box<(String, Value)>>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, link: None, next: None }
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
            link: link.map(|(label, url)| Box::new((label.into(), url.into()))),
            next: None,
        }
    }

    /// Offers `screen` first, as the way to fix this.
    pub fn fix(self, label: &str, screen: Value) -> Self {
        Self { settings: false, next: Some(Box::new((label.into(), screen))), ..self }
    }

    fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": self.link, "next": self.next})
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
    let mut ids = vec![refresh(view)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let Some(label) = fault["next"][0].as_str() {
        ids.insert(0, view.action(label, "push", fault["next"][1].clone()));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if app_page["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({}))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

fn continues(screen: &Value) -> bool {
    !(screen["more"].is_null() || screen["more"] == false) && array(&screen["rows"]).len() < MOST_ROWS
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
    if page.root["type"] == "List" || page.root["type"] == "Grid" {
        let props = &mut page.root["props"];
        props["__hasServerSearch"] = json!(true);
        props["filtering"] = json!(false);
        if continues(&screen) {
            props["pagination"] = json!({"hasMore": true});
        }
        if array(&screen["rows"]).len() >= MOST_ROWS && screen["more"] != false && !screen["more"].is_null() && page.root["type"] == "List" {
            let last = Row { id: "end-of-list", title: "Only the first entries are listed", subtitle: "Search or filter to find others", ..Row::default() };
            if let Some(children) = page.root["children"].as_array_mut() {
                children.push(last.build());
            }
        }
        if screen["server"] != true {
            narrow(&mut page.root, text(&screen, "query"));
            let mut used = std::collections::HashSet::new();
            wanted(&page.root, &mut used);
            view.actions.retain(|action| used.contains(text(action, "id")));
        }
    }
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, &page.title, page.root);
    reply["refreshMs"] = json!(page.poll);
    state["polls"] = json!(page.poll.is_some());
    reply
}

/// Every action a node or one of its children offers.
fn wanted(node: &Value, used: &mut std::collections::HashSet<String>) {
    used.extend(array(&node["props"]["actionIds"]).iter().filter_map(|id| Some(id.as_str()?.to_owned())));
    for child in array(&node["children"]) {
        wanted(child, used);
    }
}

/// Keeps the rows in which every word of `query` occurs.
fn narrow(root: &mut Value, query: &str) {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return;
    }
    let matches = |item: &Value| {
        let props = &item["props"];
        let mut hay = format!("{} {}", text(props, "title"), text(props, "subtitle"));
        for word in array(&props["keywords"]).iter().filter_map(Value::as_str) {
            hay.push(' ');
            hay.push_str(word);
        }
        let hay = hay.to_lowercase();
        words.iter().all(|word| hay.contains(word))
    };
    let kind = if root["type"] == "Grid" { "Grid" } else { "List" };
    let (item, group) = (format!("{kind}.Item"), format!("{kind}.Section"));
    let Some(children) = root["children"].as_array_mut() else { return };
    if children.iter().all(|child| child["type"] != item && child["type"] != group) {
        return;
    }
    for child in children.iter_mut().filter(|child| child["type"] == group) {
        if let Some(rows) = child["children"].as_array_mut() {
            rows.retain(&matches);
        }
    }
    children.retain(|child| {
        if child["type"] == item { matches(child) } else { child["type"] != group || !array(&child["children"]).is_empty() }
    });
    if children.iter().all(|child| child["type"] != item && child["type"] != group) {
        let shown = ui::clean_line(query, 80);
        *children = vec![ui::empty(&format!("{kind}.EmptyView"), "No Matches", &format!("Nothing here contains \u{201c}{shown}\u{201d}."), &[])];
    }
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
        "extension:refresh-session" => load(app, ctx, state).await,
        "extension:search-text-changed" => {
            let mut screen = top(state);
            let query = json!(ui::clean_line(text(payload, "searchText"), 300));
            state["typed"] = query.clone();
            screen["query"] = query;
            let server = screen["server"] == true;
            put(state, screen);
            if server {
                load(app, ctx, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if !continues(&screen) {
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
            // The search field shows what was typed last, on whichever screen that was. Text that was
            // already there when this screen was left does not count: it may belong to a screen below.
            let mut screen = top(state);
            let other = state["typed"].is_string() && state["typed"] != screen["left"] && text(&screen, "query") != text(state, "typed");
            if other {
                screen["query"] = state["typed"].clone();
            }
            let search = other && screen["server"] == true;
            put(state, screen);
            // Something below was changed from a screen above it.
            if state["stale"].take() == true || search { After::Reload } else { After::Redraw }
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
            let mut below = top(state);
            below["left"] = state["typed"].clone();
            put(state, below);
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

/// A change. It is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request) -> Result<web::Reply, String> {
    request.send().await.map_err(|error| {
        format!("{error} The change may still have gone through; refresh and look before trying again.")
    })
}

/// The service's own words about a failure, if it gave any.
fn reason(reply: &web::Reply) -> String {
    let said = reply.json().unwrap_or_default();
    let paths = [
        &said["message"], &said["error"]["message"], &said["error"], &said["errors"][0]["detail"],
        &said["errors"][0]["message"], &said["errors"][0], &said["detail"], &said["data"]["moreInfo"],
    ];
    ui::clean_line(paths.iter().find_map(|v| v.as_str()).unwrap_or_default(), 300)
}

/// What a service answered as JSON, or why it cannot be used. `key` says where the key belongs.
pub fn answer(reply: web::Reply, service: &str, key: &str) -> Result<Value, Fault> {
    if reply.ok() {
        if reply.body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        return reply.json().map_err(|_| {
            Fault::titled(&format!("{service} Sent an Unreadable Answer"), "It was not valid JSON. Try again later.")
        });
    }
    let said = reason(&reply);
    let or = |fallback: &str| if said.is_empty() { fallback.to_owned() } else { said.clone() };
    Err(match reply.status {
        401 => Fault::setup(&format!("{service} Rejected the Key"), key, None),
        403 => Fault::setup(&format!("{service} Refused Access"), or("The key has no permission for this."), None),
        404 => Fault::titled("Not Found", format!("{service} could not find that. It may have been deleted.")),
        429 => Fault::titled("Too Many Requests", format!("{service} is limiting requests. Wait a moment and refresh.")),
        status @ 500..=599 => Fault::titled(&format!("{service} Is Having Problems"), format!("It answered with HTTP {status}. Try again later.")),
        status => Fault::titled(&format!("{service} Refused the Request"), or(&format!("It answered with HTTP {status}."))),
    })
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

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A time in one of the usual spellings. Without a zone it is taken as UTC.
pub fn when(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(time) = DateTime::parse_from_rfc3339(raw) {
        return Some(time.with_timezone(&Utc));
    }
    let raw = raw.trim();
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())
        .or_else(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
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

pub fn icon(name: &str, tint: &str) -> Value {
    json!({"source": format!("raycast-{name}"), "tintColor": tint})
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
            .filter(|a| a["text"].as_str().or(a["tag"]["value"].as_str()).or(a["date"].as_str()).is_some_and(|s| !s.is_empty()))
            .collect();
        item["props"]["accessories"] = Value::Array(shown);
        if !self.keywords.is_empty() {
            item["props"]["keywords"] = json!(self.keywords);
        }
        item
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
        values.retain(|name, _| {
            let name = name.to_lowercase();
            !["secret", "key", "code", "token"].iter().any(|private| name.contains(private))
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

/// A small file for choices that are not private, such as the last filter.
pub async fn recall(ctx: &ExtensionContext, name: &str) -> Value {
    let path = ctx.paths.data_dir.join(format!("{name}.json"));
    let read = tokio::task::spawn_blocking(move || std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()));
    read.await.ok().flatten().unwrap_or(Value::Null)
}

pub async fn remember(ctx: &ExtensionContext, name: &str, value: &Value) -> Result<(), String> {
    let folder = ctx.paths.data_dir.clone();
    let path = folder.join(format!("{name}.json"));
    let bytes = value.to_string();
    let write = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
        std::io::Write::write_all(&mut temp, bytes.as_bytes())?;
        temp.persist(path)?;
        Ok(())
    });
    write.await.ok().and_then(Result::ok).ok_or_else(|| "Could not save that choice".into())
}

/// One part of a path or a query, percent-encoded.
pub fn enc(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect::<String>().replace('+', "%20")
}

pub fn money(amount: f64, currency: &str) -> String {
    let currency = currency.trim().to_uppercase();
    let places = if matches!(currency.as_str(), "JPY" | "KRW" | "VND" | "CLP" | "ISK") { 0 } else { 2 };
    let shown = grouped(amount.abs(), places, ".", ",");
    let sign = if amount < 0.0 { "-" } else { "" };
    let symbol = match currency.as_str() {
        "USD" => "$",
        "EUR" => "\u{20ac}",
        "GBP" => "\u{a3}",
        "JPY" => "\u{a5}",
        "" => "",
        other => return format!("{sign}{} {shown}", ui::clean_line(other, 8)),
    };
    format!("{sign}{symbol}{shown}")
}

pub fn grouped(amount: f64, places: usize, decimal: &str, thousands: &str) -> String {
    let text = format!("{amount:.places$}");
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut out = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) && whole.chars().all(|c| c.is_ascii_digit()) {
            out.push_str(thousands);
        }
        out.push(digit);
    }
    if !fraction.is_empty() {
        out.push_str(decimal);
        out.push_str(fraction);
    }
    out
}

/// A number that may arrive as text.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())
}

/// A remote picture as an icon, or the named icon.
pub fn picture(url: &str, fallback: &str) -> Value {
    match web::safe_link(url).filter(|link| link.starts_with("https://")) {
        Some(link) => json!({"source": link}),
        None => icon(fallback, "secondaryText"),
    }
}

/// An accessory that shows how long ago something was.
pub fn date(raw: &str) -> Value {
    json!({"date": when(raw).map(|t| t.to_rfc3339())})
}

/// A server address from the settings, without a trailing slash. `https` is assumed.
pub fn server(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_end_matches('/');
    let full = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
    let mut url = url::Url::parse(&web::safe_link(&full)?).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.as_str().trim_end_matches('/').to_owned())
}
/// A name nobody else uses, such as the id of a new entry.
pub fn unique() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "The system gave no random numbers")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// What was typed into a form field, without spaces around it.
pub fn given<'a>(payload: &'a Value, field: &str) -> &'a str {
    text(&payload["formValues"], field).trim()
}

pub fn checked(payload: &Value, field: &str) -> bool {
    payload["formValues"][field] == true || payload["formValues"][field] == "true"
}

/// Rows of "name: value" that can be searched and copied one by one.
pub fn facts(view: &mut View, facts: &[(&str, String)], open: Option<(&str, &str)>) -> Vec<Value> {
    let open: Option<String> = open.map(|(label, url)| view.action(label, "open", url));
    let shown = facts.iter().enumerate().filter(|(_, (_, value))| !value.is_empty());
    shown
        .map(|(index, (name, value))| {
            let mut actions = vec![copy(view, "Copy Value", value, "Copied")];
            actions.extend(open.clone());
            Row { id: &format!("fact-{index}"), title: name, accessories: vec![note(ui::clean_line(value, 500))], keywords: vec![ui::clean_line(value, 500)], actions, ..Row::default() }.build()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        for raw in ["2024-05-01T10:00:00Z", "2024-05-01 10:00:00", "2024-05-01T10:00:00.000", "2024-05-01T15:00:00+05:00"] {
            assert_eq!(when(raw).map(|t| t.timestamp()), Some(1_714_557_600), "{raw}");
        }
        assert!(when("2024-05-01").is_some());
        assert_eq!((when(""), when("soon \u{1F600}")), (None, None));
    }

    #[test]
    fn money_and_addresses() {
        assert_eq!(money(1234567.5, "usd"), "$1,234,567.50");
        assert_eq!(money(-3.0, "KZT"), "-KZT 3.00");
        assert_eq!(money(1000.0, "JPY"), "\u{a5}1,000");
        assert_eq!(grouped(1234.5, 2, ",", "."), "1.234,50");
        assert_eq!(server(" shop.example/a/?x=1 ").as_deref(), Some("https://shop.example/a"));
        assert_eq!(server("http://localhost:8080/").as_deref(), Some("http://localhost:8080"));
        assert_eq!((server(""), server("ftp://a.example")), (None, None));
        assert_eq!(enc("a b/я"), "a%20b%2F%D1%8F");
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
    fn typed_text_filters_rows_and_sections() {
        let row = |title: &str, words: Value| ui::node("List.Item", json!({"title": title, "keywords": words}), vec![]);
        let page = || list(vec![ui::section("A", vec![row("Чай \u{1F375}", json!([])), row("Coffee", json!(["mocha"]))]), row("Milk", json!([]))], json!({}));
        let kept = |query: &str| {
            let mut root = page();
            narrow(&mut root, query);
            root
        };
        assert_eq!(kept(" "), page());
        assert_eq!(kept("ЧАЙ")["children"], json!([ui::section("A", vec![row("Чай \u{1F375}", json!([]))])]));
        assert_eq!(kept("coffee moc")["children"][0]["children"][0]["props"]["title"], "Coffee");
        assert_eq!(kept("\u{1F600}")["children"][0]["type"], "List.EmptyView");
        let mut form = ui::node("List", json!({}), vec![ui::empty("List.EmptyView", "Set a key", "", &[])]);
        narrow(&mut form, "x");
        assert_eq!(form["children"][0]["props"]["title"], "Set a key");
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