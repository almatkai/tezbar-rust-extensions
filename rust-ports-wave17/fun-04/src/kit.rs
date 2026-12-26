//! What the extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use serde_json::{json, Value};
use std::{future::Future, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// Rows that are shown at first and added by every "load more".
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
}

pub struct Page {
    pub title: String,
    pub root: Value,
    /// The screen wants to be loaded again at the interval of the command.
    pub polls: bool,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root, polls: false }
    }
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows. `screen["searching"]` is true when only the query changed, and
    /// `screen["polled"]` when nobody asked but the interval of the command is over.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The user came near the end of a list that said it has more.
    fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        set(screen, "shown", shown(screen) + ROWS);
        async { Ok(()) }
    }
    /// The menu beside the search field. It is there on an error page too, as a way out.
    fn menu(&self, _screen: &Value, _view: &mut View) -> Option<Value> {
        None
    }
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

/// Writes one field, if `value` is an object.
pub fn set(value: &mut Value, key: &str, new: impl Into<Value>) {
    if let Some(fields) = value.as_object_mut() {
        fields.insert(key.to_owned(), new.into());
    }
}

/// How many rows of a long list are on the screen.
pub fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS)
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Why {
    /// Opened, or the user asked for it.
    Wanted,
    /// Only the query changed: data fetched before may be used again.
    Searching,
    /// The interval of the command is over.
    Polled,
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, why: Why) {
    let mut screen = top(state);
    set(&mut screen, "searching", why == Why::Searching);
    set(&mut screen, "polled", why == Why::Polled);
    let fault = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    set(&mut screen, "fault", fault);
    put(state, screen);
}

fn fault_page(screen: &Value, menu: bool, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![refresh(view)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true || menu {
        // Keep the search field, so the user can also change the query.
        let empty = ui::empty("List.EmptyView", title, message, &ids);
        list(vec![empty], json!({"__hasServerSearch": screen["server"] == true, "filtering": false, "searchText": text(screen, "query"), "actionIds": ids}))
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
    let menu = app.menu(&screen, &mut view);
    let mut page = if screen["fault"].is_object() { fault_page(&screen, menu.is_some(), &mut view) } else { app.draw(&screen, &mut view) };
    if let Some(menu) = menu {
        set(&mut page.root["props"], "searchBarAccessory", menu);
    }
    if depth > 1 {
        let back = view.callback("back", Value::Null);
        set(&mut page.root["props"], "backActionId", back);
    }
    let reply = view.finish(state, &page.title, page.root);
    set(state, "polls", page.polls);
    reply
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    set(&mut reply, "effects", json!([{"kind": "toast", "style": style, "title": title, "message": message}]));
    reply
}

/// Changes a store and hands back what the change returned.
pub async fn change<T: Send + 'static>(ctx: &ExtensionContext, store: &str, work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    sdk::update_store(ctx, store, move |value| {
        if !value.is_object() {
            *value = json!({});
        }
        let _ = send.send(work(value)?);
        Ok(())
    })
    .await?;
    receive.recv().map_err(|error| error.to_string())
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// Whether every word of the query is in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let hay = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

/// A whole number with a comma between thousands.
pub fn grouped(value: f64) -> String {
    let digits = format!("{:.0}", value.abs());
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if value <= -0.5 { format!("-{out}") } else { out }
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
            load(app, ctx, state, Why::Wanted).await;
        }
        // The app asks at one fixed interval for every screen of the command.
        "extension:refresh-session" if state["polls"] != true => return Ok(sdk::unchanged()),
        "extension:refresh-session" => load(app, ctx, state, Why::Polled).await,
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            set(&mut screen, "query", ui::clean_line(text(payload, "searchText"), 300));
            set(&mut screen, "shown", Value::Null);
            put(state, screen);
            load(app, ctx, state, Why::Searching).await;
        }
        "extension:load-more" => {
            let mut screen = top(state);
            let result = app.more(ctx, &mut screen).await;
            put(state, screen);
            if let Err(fault) = result {
                return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
            }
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
            let stale = state["stale"] == true;
            set(state, "stale", false);
            if stale { After::Reload } else { After::Redraw }
        }
        "refresh" => After::Reload,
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
    Ok(match after {
        After::Stay => sdk::unchanged(),
        After::Redraw => draw(app, state),
        After::Said(title, message) => with_toast(draw(app, state), &title, &message, true),
        After::Reload => {
            load(app, ctx, state, Why::Wanted).await;
            draw(app, state)
        }
        After::Changed(title, message) => {
            load(app, ctx, state, Why::Wanted).await;
            set(state, "stale", true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state, Why::Wanted).await;
            draw(app, state)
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

/// The JSON of a good answer, or what went wrong in words. `service` starts the sentences.
pub fn judge(reply: web::Reply, service: &str) -> Result<Value, Fault> {
    let (title, message) = match reply.status {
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

/// While the user types, the app drops a search for the next one: a short wait saves most requests.
pub async fn settle(screen: &Value) {
    if screen["searching"] == true && !cfg!(feature = "fixture-network") {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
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

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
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

/// The path part of a value that came from a service, or nothing when it could lead elsewhere.
pub fn id(value: &Value) -> String {
    let id = show(value);
    if id.len() <= 300 && !id.contains(['/', '\\', '?', '#', '%']) && id != ".." { id } else { String::new() }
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

/// A picture made of one character. The app draws only a few of the built-in icons.
pub fn glyph(glyph: &str, tint: &str) -> Value {
    json!({"source": glyph, "tintColor": tint})
}

/// A picture from the network, or the character when there is no secure address.
pub fn picture(url: &str, otherwise: &str) -> Value {
    match web::safe_link(url).filter(|url| url.starts_with("https://")) {
        Some(url) => json!({"source": url}),
        None => glyph(otherwise, "secondarytext"),
    }
}

/// The address for a picture in markdown.
pub fn markdown_picture(name: &str, url: &str) -> String {
    match web::safe_link(url).filter(|url| url.starts_with("https://")) {
        Some(url) => format!("![{}](<{}>)", ui::escape_markdown(&ui::clean_line(name, 200)), url.replace(['<', '>'], "")),
        None => String::new(),
    }
}

/// Text from outside for one cell of a markdown table.
pub fn cell(value: &str) -> String {
    ui::escape_markdown(&ui::clean_line(value, 500))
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
        let shown: Vec<Value> = self
            .accessories
            .into_iter()
            .filter(|a| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty()))
            .collect();
        let mut props = json!({
            "id": self.id,
            "title": if title.is_empty() { "Untitled" } else { &title },
            "subtitle": ui::clean_line(self.subtitle, 300),
            "actionIds": self.actions,
            "accessories": shown,
        });
        if !self.icon.is_null() {
            set(&mut props, "icon", self.icon);
        }
        if !self.keywords.is_empty() {
            set(&mut props, "keywords", self.keywords);
        }
        ui::node("List.Item", props, vec![])
    }
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// The properties of a list that searches by itself.
pub fn searched(screen: &Value, placeholder: &str, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": placeholder,
        "searchText": text(screen, "query"), "pagination": {"hasMore": more, "pageSize": ROWS},
    })
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    Tags(&'static str, Vec<(String, &'static str)>),
    Link(&'static str, String, String),
    Line,
}

/// Empty values are left out, and so are lines with nothing on one of their sides.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let mut nodes = vec![];
    let mut line = false;
    for fact in facts {
        let node = match fact {
            Fact::Label(title, value) if !value.trim().is_empty() => ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]),
            Fact::Tags(title, tags) if !tags.is_empty() => {
                let tags = tags.into_iter().map(|(text, color)| ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&text, 200), "color": color}), vec![]));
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
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    let nodes = metadata("Detail.Metadata", facts);
    if !nodes.is_empty() {
        set(&mut root, "metadata", ui::node("Detail.Metadata", json!({}), nodes));
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Fact>) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 20_000)}), vec![]);
    set(&mut panel, "metadata", ui::node(prefix, json!({}), metadata(prefix, facts)));
    set(item, "children", vec![panel]);
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        set(action, "style", "destructive");
    }
    id
}

/// Gives the last added action a shortcut.
pub fn key(view: &mut View, key: &str) {
    if let Some(action) = view.actions.last_mut() {
        set(action, "shortcut", json!({"modifiers": ["cmd"], "key": key}));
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
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, extra: Value) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": screen["values"][id].as_str().unwrap_or_default()});
    if let Some(error) = screen["errors"][id].as_str() {
        set(&mut props, "error", error);
    }
    let mut children = vec![];
    for (name, value) in extra.as_object().into_iter().flatten() {
        if name == "options" {
            let item = format!("Form.{kind}.Item");
            children = array(value).iter().map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![])).collect();
        } else {
            set(&mut props, name, value.clone());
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

/// Keeps what was typed, except private values, and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !["webhook", "code"].iter().any(|part| name.to_lowercase().contains(part)));
    }
    let errors_by_field: serde_json::Map<String, Value> = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect();
    set(screen, "values", values);
    set(screen, "errors", errors_by_field);
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_numbers() {
        assert!(matches("мир А", &["Привет", "Мир a а"]) && !matches("мир нет", &["Мир"]) && matches(" ", &[]));
        assert_eq!([0.0, 999.4, -1234.0, 1234567.0].map(grouped), ["0", "999", "-1,234", "1,234,567"]);
        assert_eq!(String::from(Fault::titled("A", "b")), "A: b");
        assert_eq!(title_case("dam_BATTLE-ground"), "Dam Battle Ground");
        assert_eq!([json!("a-1"), json!(7), json!("../x"), json!("a?b"), json!(null)].map(|v| id(&v)), ["a-1", "7", "", "", ""]);
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
        assert_eq!(number(&json!("1.5")), Some(1.5));
        assert_eq!((number(&json!("NaN")), number(&json!(null))), (None, None));
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
    }

    #[test]
    fn a_failed_form_keeps_input_but_nothing_private() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"name": "x", "webhookUrl": "s3"}}), &[("name", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "name", "Name", &screen, json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "name", "title": "Name", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn pictures_need_a_secure_address() {
        assert_eq!(picture("https://a.example/x.png", "?"), json!({"source": "https://a.example/x.png"}));
        for bad in ["http://a.example/x.png", "javascript:1", "", "file:///srv/x"] {
            assert_eq!(picture(bad, "?")["source"], "?");
            assert_eq!(markdown_picture("n", bad), "");
        }
        assert_eq!(markdown_picture("a]b\n", "https://a.example/x y>.png"), "![a\\]b](<https://a.example/x%20y%3E.png>)");
    }

    #[test]
    fn writing_into_something_else_does_nothing() {
        let mut value = json!([1]);
        set(&mut value, "a", 1);
        assert_eq!(value, json!([1]));
    }
}
