//! What the extensions share: a stack of screens, rows, forms and answers of services. From the
//! accepted lane `other-04`, with a line chart added.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` says who searches: absent for the app itself, "here" for the rows a screen
//! already holds (see `visible`), "remote" when every change of the text is a new request.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::{
    fmt::Write,
    future::Future,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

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
    pub link: Option<(String, String)>,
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

impl Fault {
    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), ..Self::from(message.into()) }
    }

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::titled(title, message) }
    }

    pub fn link(mut self, label: &str, url: &str) -> Self {
        self.link = Some((label.into(), url.into()));
        self
    }

    fn json(&self) -> Value {
        let link = self.link.as_ref().map(|(label, url)| json!([label, url]));
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": link})
    }
}

/// What to do after an action. The text is a success message.
pub enum After {
    Stay,
    Redraw,
    Reload,
    Said(String),
    /// Open another screen.
    Push(Value),
    /// Close this screen, and show the one below as it is now.
    Back(String),
}

pub trait App: Sync {
    fn home(&self, command: &str, payload: &Value) -> Value;
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The title and the root node.
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    /// Actions beyond the ones every extension has: open, copy, settings, back, refresh, push.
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
    /// Is it time to load again? Asked at every tick of a command with `refreshMs`, and when
    /// background work asks for a new drawing.
    fn due(&self, _screen: &Value) -> bool {
        false
    }
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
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
    if let (Some(menu), Some(children)) = (menu, root["children"].as_array_mut()) {
        children.insert(0, menu);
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
            let remote = screen["search"] == "remote";
            if !screen["search"].is_string() {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["shown"] = json!(ROWS);
            put(state, screen);
            if remote {
                // The next letter cancels this call, so a word typed at once is one request.
                tokio::time::sleep(Duration::from_millis(250)).await;
                load(app, ctx, payload, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["fault"].is_object() {
                return Ok(sdk::unchanged());
            }
            let here = screen["search"] == "here";
            if here {
                screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
            }
            if screen["more"] == true && !(here && !text(&screen, "query").trim().is_empty()) {
                screen["appending"] = json!(true);
                if let Err(fault) = app.load(ctx, payload, &mut screen).await {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
            } else if !here {
                return Ok(sdk::unchanged());
            }
            put(state, screen);
        }
        "extension:refresh-session" => {
            let before = top(state);
            if before["fault"].is_object() || !app.due(&before) {
                return Ok(sdk::unchanged());
            }
            load(app, ctx, payload, state).await;
            if top(state)["fault"].is_object() {
                // Old numbers are better than none; the next tick tries again.
                put(state, before);
                return Ok(sdk::unchanged());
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
    let after = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, text(&data, "text"), text(&data, "said")).await,
        "settings" => return open_settings(ctx).await,
        "back" => {
            pop(state);
            // Something may have changed while another screen was on top.
            if app.due(&top(state)) { After::Reload } else { After::Redraw }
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
    let said = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => String::new(),
        After::Said(said) => said,
        After::Reload => {
            load(app, ctx, payload, state).await;
            String::new()
        }
        After::Back(said) => {
            pop(state);
            load(app, ctx, payload, state).await;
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

/// Asks before something that cannot be undone.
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

/// What a bad status means in words. `service` starts the sentences.
pub fn refused(status: u16, service: &str) -> Fault {
    let (title, message) = match status {
        401 => ("Not Signed In", format!("{service} did not accept the key.")),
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

/// A setting on one line, or `None` when it is empty.
pub fn setting<'a>(payload: &'a Value, name: &str) -> Option<&'a str> {
    let value = text(&payload["preferences"], name).trim();
    (!value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)).then_some(value)
}

/// A key from the settings that is safe to send in a header.
pub fn key<'a>(payload: &'a Value, name: &str) -> Option<&'a str> {
    setting(payload, name).filter(|key| key.bytes().all(|b| b.is_ascii_graphic()))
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

/// A finite number, also when a service writes it as text.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|number| number.is_finite())
}

/// Like `show`, for use inside markdown.
pub fn md(value: &Value) -> String {
    ui::escape_markdown(&show(value))
}

pub fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS)
}

/// The rows of a screen that searches "here": those with every word of the query in the text that
/// `words` gives, as many as the user scrolled to, and whether there are more.
pub fn visible<'a>(screen: &Value, rows: impl Iterator<Item = &'a Value>, words: impl Fn(&Value) -> String) -> (Vec<&'a Value>, bool) {
    let query = text(screen, "query").to_lowercase();
    let query: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<&Value> = rows
        .filter(|row| {
            let text = if query.is_empty() { String::new() } else { words(row).to_lowercase() };
            query.iter().all(|word| text.contains(word))
        })
        .take(shown(screen).saturating_add(1))
        .collect();
    let more = found.len() > shown(screen);
    found.truncate(shown(screen));
    (found, more)
}

/// The properties of a List that searches itself.
pub fn props(screen: &Value, placeholder: &str, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"),
        "searchBarPlaceholder": placeholder, "pagination": {"hasMore": more},
    })
}

/// The same with a panel beside the rows, for items with an `aside`.
pub fn with_panel(mut props: Value) -> Value {
    props["isShowingDetail"] = json!(true);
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

/// A picture from the network as the icon of a row, or `otherwise`.
pub fn picture_or(url: &str, otherwise: Value) -> Value {
    web::safe_link(url).filter(|url| url.starts_with("https://")).map_or(otherwise, Value::String)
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
            "id": self.id, "title": title, "subtitle": ui::clean_line(self.subtitle, 300), "icon": self.icon,
            "accessories": extras, "actionIds": self.actions,
        });
        ui::node("List.Item", props, vec![])
    }
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    /// A label whose title comes from a service.
    Named(String, String),
    Link(&'static str, String, String),
    Line,
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let label = |title: &str, value: &str| {
        (!value.trim().is_empty()).then(|| ui::node(&format!("{prefix}.Label"), json!({"title": ui::clean_line(title, 200), "text": ui::clean_line(value, 1000)}), vec![]))
    };
    let node = |fact| match fact {
        Fact::Label(title, value) => label(title, &value),
        Fact::Named(title, value) => label(&title, &value),
        Fact::Link(title, text, url) => {
            let url = web::safe_link(&url)?;
            Some(ui::node(&format!("{prefix}.Link"), json!({"title": title, "text": ui::clean_line(&text, 300), "target": url}), vec![]))
        }
        Fact::Line => Some(ui::node(&format!("{prefix}.Separator"), json!({}), vec![])),
    };
    facts.into_iter().filter_map(node).collect()
}

/// A Detail, with a panel at its side when there are facts.
pub fn detail(markdown: &str, facts: Vec<Fact>, actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    let nodes = metadata("Detail.Metadata", facts);
    if !nodes.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Fact>) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 60_000)}), vec![]);
    let nodes = metadata(prefix, facts);
    if !nodes.is_empty() {
        panel["metadata"] = ui::node(prefix, json!({}), nodes);
    }
    item["children"] = json!([panel]);
}

/// An action that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn refresh(view: &mut View) -> String {
    view.action("Refresh", "refresh", Value::Null)
}

pub fn open(view: &mut View, title: &str, url: &str) -> String {
    view.action(title, "open", url)
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A form field. The app keeps what was typed when a form is drawn again under the same id.
pub fn field(kind: &str, id: &str, title: &str, default: Value, extra: Value) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": default});
    for (name, value) in extra.as_object().into_iter().flatten() {
        props[name] = value.clone();
    }
    ui::node(&format!("Form.{kind}"), props, vec![])
}

/// A Dropdown of (value, title) pairs.
pub fn choice(id: &str, title: &str, default: &str, options: Vec<(String, String)>) -> Value {
    let mut node = field("Dropdown", id, title, json!(default), json!({}));
    node["children"] = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
    node
}

/// Makes a field call back at every change. Its route keeps one id, so no change is lost; the new
/// value arrives as `formValues.value`.
pub fn live(view: &mut View, field: &mut Value, verb: &str) {
    view.routes.insert(verb.into(), json!({"verb": verb, "data": null}));
    field["props"]["actionId"] = json!(verb);
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Milliseconds since 1970 from RFC 3339, or from the same without a colon in the offset or
/// without any offset, which then means UTC.
pub fn moment(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let exact = DateTime::parse_from_rfc3339(raw).or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f%z"));
    let bare = || chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|at| at.and_utc().timestamp_millis());
    exact.ok().map(|at| at.timestamp_millis()).or_else(bare)
}

/// A moment in the user's own time.
pub fn local(ms: i64, format: &str) -> String {
    DateTime::from_timestamp_millis(ms).map(|at| at.with_timezone(&Local).format(format).to_string()).unwrap_or_default()
}

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

/// How far away a moment is, in the largest unit that fits: "in 5 minutes", "3 days ago".
pub fn distance(from: i64, to: i64) -> String {
    let seconds = to.saturating_sub(from) / 1000;
    let size = seconds.unsigned_abs();
    let units = [(31_536_000, "year"), (2_592_000, "month"), (604_800, "week"), (86_400, "day"), (3_600, "hour"), (60, "minute")];
    let Some((count, unit)) = units.iter().find(|(length, _)| size >= *length).map(|(length, unit)| (size / length, unit)) else {
        return "now".into();
    };
    let plural = if count == 1 { "" } else { "s" };
    if seconds < 0 { format!("{count} {unit}{plural} ago") } else { format!("in {count} {unit}{plural}") }
}

/// The digits of a whole number with commas between the thousands.
pub fn commas(whole: &str) -> String {
    let mut out = String::new();
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A number with commas between the thousands and at most two decimals, as the services show it.
pub fn grouped(number: f64) -> String {
    if !number.is_finite() {
        return "0".into();
    }
    let fixed = format!("{:.2}", number.abs());
    let (whole, part) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let mut out = commas(whole);
    let part = part.trim_end_matches('0');
    if !part.is_empty() {
        out.push('.');
        out.push_str(part);
    }
    if number < 0.0 && out != "0" { format!("-{out}") } else { out }
}

/// Rows under the headline that each of them names, in the order given.
pub fn sections(rows: Vec<(String, Value)>) -> Vec<Value> {
    let mut out: Vec<(String, Vec<Value>)> = vec![];
    for (headline, row) in rows {
        match out.last_mut().filter(|(last, _)| *last == headline) {
            Some((_, rows)) => rows.push(row),
            None => out.push((headline, vec![row])),
        }
    }
    out.into_iter().map(|(headline, rows)| ui::section(&ui::clean_line(&headline, 300), rows)).collect()
}

/// A line chart of prices as a picture for markdown: green when the last value is not below the
/// first, red otherwise. Empty with fewer than two points.
pub fn chart(values: &[f64]) -> String {
    const WIDTH: f64 = 640.0;
    const HEIGHT: f64 = 200.0;
    const EDGE: f64 = 8.0;
    let values: Vec<f64> = values.iter().copied().filter(|value| value.is_finite()).collect();
    let (Some(first), Some(last), true) = (values.first(), values.last(), values.len() > 1) else { return String::new() };
    let (low, high) = values.iter().fold((f64::MAX, f64::MIN), |(low, high), value| (low.min(*value), high.max(*value)));
    let span = if high > low { high - low } else { 1.0 };
    // More points than pixels only make the picture heavy.
    let step = values.len().div_ceil(400);
    let mut points: Vec<f64> = values.iter().copied().step_by(step).collect();
    if !(values.len() - 1).is_multiple_of(step) {
        points.push(*last);
    }
    let mut path = String::new();
    let mut x = EDGE;
    let width = (WIDTH - EDGE * 2.0) / u32::try_from(points.len() - 1).map_or(1.0, f64::from);
    for (index, value) in points.iter().enumerate() {
        let y = HEIGHT - EDGE - (value - low) / span * (HEIGHT - EDGE * 2.0);
        let _ = write!(path, "{}{x:.1},{y:.1} ", if index == 0 { 'M' } else { 'L' });
        x += width;
    }
    let color = if last >= first { "#22A06B" } else { "#E5484D" };
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{WIDTH}\" height=\"{HEIGHT}\" viewBox=\"0 0 {WIDTH} {HEIGHT}\"><path d=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2.5\" stroke-linejoin=\"round\"/></svg>",
        path.trim_end()
    );
    format!("![Chart](data:image/svg+xml;base64,{})", STANDARD.encode(svg))
}

/// Changes one entry of a private file and answers with its new value.
pub async fn change(ctx: &ExtensionContext, store: &str, entry: &'static str, work: impl FnOnce(Value) -> Value + Send + 'static) -> Result<Value, Fault> {
    let edit = move |store: &mut Value| {
        let store = store.as_object_mut().ok_or("The saved file is damaged")?;
        let old = store.remove(entry).unwrap_or_default();
        store.insert(entry.into(), work(old));
        Ok(())
    };
    Ok(sdk::update_store(ctx, store, edit).await?[entry].take())
}

/// A lock that a panic elsewhere cannot poison.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs work that blocks, such as reading files, beside the other tasks.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, Fault> + Send + 'static) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Fault::from("The work was interrupted"))?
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_narrowed_and_paged() {
        let rows: Vec<Value> = (0..250).map(|n| json!(format!("Привет 👋 {n}"))).collect();
        let seen = |screen: Value| {
            let (found, more) = visible(&screen, rows.iter(), show);
            (found.len(), more)
        };
        assert_eq!(seen(json!({})), (100, true));
        assert_eq!(seen(json!({"shown": 300})), (250, false));
        assert_eq!(seen(json!({"shown": u64::MAX})), (250, false));
        assert_eq!(seen(json!({"query": "249 ПРИВЕТ"})), (1, false));
        assert_eq!(seen(json!({"query": "нет"})), (0, false));
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(&reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(&reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
    }

    #[test]
    fn settings_are_checked() {
        let payload = json!({"preferences": {"a": " x y ", "b": "", "c": "ключ", "d": "k1", "e": "a\nb"}});
        assert_eq!((setting(&payload, "a"), key(&payload, "a")), (Some("x y"), None));
        assert_eq!((setting(&payload, "b"), setting(&payload, "e"), setting(&payload, "none")), (None, None, None));
        assert_eq!((key(&payload, "c"), key(&payload, "d")), (None, Some("k1")));
    }

    #[test]
    fn moments_and_numbers() {
        assert_eq!((moment("1970-01-01T01:00:01+01:00"), moment("1970-01-01T01:00:01+0100"), moment("soon")), (Some(1000), Some(1000), None));
        assert_eq!((moment("1970-01-01T00:00:02.500000"), moment("1970-01-01T00:00:02Z")), (Some(2500), Some(2000)));
        assert_eq!(local(i64::MAX, "%Y"), "");
        for (number, text) in [(0.0, "0"), (999.999, "1,000"), (1234567.891, "1,234,567.89"), (0.5, "0.5"), (-1234.0, "-1,234"), (-0.001, "0"), (f64::NAN, "0"), (100.0, "100")] {
            assert_eq!(grouped(number), text, "{number}");
        }
        assert_eq!((number(&json!("0.06371")), number(&json!(5)), number(&json!("NaN")), number(&json!([]))), (Some(0.06371), Some(5.0), None, None));
    }

    #[test]
    fn distances() {
        for (to, words) in [(0, "now"), (59_999, "now"), (60_000, "in 1 minute"), (7_300_000, "in 2 hours"), (-86_400_000, "1 day ago"), (-2_592_000_000 * 3, "3 months ago")] {
            assert_eq!(distance(0, to), words, "{to}");
        }
        assert!(distance(i64::MIN, i64::MAX).starts_with("in "));
    }

    #[test]
    fn charts() {
        assert_eq!((chart(&[]), chart(&[1.0]), chart(&[f64::NAN, 2.0])), (String::new(), String::new(), String::new()));
        let svg = |values: &[f64]| {
            let picture = chart(values);
            let data = picture.trim_start_matches("![Chart](data:image/svg+xml;base64,").trim_end_matches(')').to_owned();
            String::from_utf8(STANDARD.decode(data).unwrap()).unwrap()
        };
        assert!(svg(&[1.0, 2.0]).contains("M8.0,192.0 L632.0,8.0") && svg(&[1.0, 2.0]).contains("#22A06B"));
        assert!(svg(&[2.0, 1.0]).contains("#E5484D") && !svg(&[5.0, 5.0]).contains("NaN"));
        let many: Vec<f64> = (0..10_000).map(f64::from).collect();
        assert!(svg(&many).len() < 10_000 && svg(&many).contains("L632.0,8.0"));
    }

    #[test]
    fn empty_facts_are_left_out() {
        let page = detail("x", vec![Fact::Label("A", " ".into()), Fact::Link("L", "open".into(), "javascript:1".into())], vec![]);
        assert!(page["metadata"].is_null());
        let page = detail("x", vec![Fact::Label("A", "1".into()), Fact::Line, Fact::Named("T".into(), "t".into())], vec![]);
        assert_eq!(page["metadata"]["children"].as_array().map(Vec::len), Some(3));
    }
}
