//! What the extensions share: a stack of screens, rows, tiles, forms and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` says who searches: absent for the app itself, "here" for the rows a screen
//! already holds (see `visible`), "remote" when every change of the text is a new request.
//! `screen["grid"]` is true when the screen draws tiles instead of rows.
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime};
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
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

/// For commands without a view, which can only say what is wrong.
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
    /// Leave the command and go back to the start of Tezbar.
    Left(String),
}

pub trait App: Sync {
    fn home(&self, command: &str, payload: &Value) -> Value;
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The title and the root node.
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    fn act(
        &self,
        ctx: &ExtensionContext,
        verb: &str,
        data: Value,
        payload: &Value,
        screen: &mut Value,
    ) -> impl Future<Output = Result<After, Fault>> + Send;
    /// The menu beside the search field. It also stays when the screen could not be loaded.
    fn menu(&self, _screen: &Value, _view: &mut View) -> Option<Value> {
        None
    }
    /// Is it time to fetch again? Asked at every tick of a command with `refreshMs`.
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
        collection(screen, vec![nothing(screen, title, message, &ids)], props(screen, "Search", false))
    } else if has_menu {
        collection(screen, vec![nothing(screen, title, message, &ids)], json!({}))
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
            } else if screen["search"] == "here" {
                screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
            } else if screen["more"] == true {
                screen["appending"] = json!(true);
                if let Err(fault) = app.load(ctx, payload, &mut screen).await {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
            } else {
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
            After::Redraw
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
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, payload, state).await;
            String::new()
        }
        After::Left(said) => {
            // The work is done; a window that stays open is no reason to report a failure.
            if ctx.pop_to_root(true).await.is_ok() {
                return Ok(sdk::no_view(&said));
            }
            said
        }
    };
    let reply = draw(app, state);
    Ok(if said.is_empty() { reply } else { with_toast(reply, &said, "", true) })
}

async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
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

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

/// Pastes into the program underneath.
pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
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

/// Like `show`, with something to say when there is nothing.
pub fn show_or(value: &Value, otherwise: &str) -> String {
    let shown = show(value);
    if shown.is_empty() { otherwise.into() } else { shown }
}

/// Like `show`, for use inside markdown.
pub fn md(value: &Value) -> String {
    ui::escape_markdown(&show(value))
}

fn shown(screen: &Value) -> usize {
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

/// The properties of a List or Grid that searches itself.
pub fn props(screen: &Value, placeholder: &str, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"),
        "searchBarPlaceholder": placeholder, "pagination": {"hasMore": more},
    })
}

/// Adds one property to those of `props`.
pub fn also(mut props: Value, name: &str, value: impl Into<Value>) -> Value {
    if let Some(props) = props.as_object_mut() {
        props.insert(name.into(), value.into());
    }
    props
}

/// The List or Grid of a screen.
pub fn collection(screen: &Value, children: Vec<Value>, props: Value) -> Value {
    ui::node(if screen["grid"] == true { "Grid" } else { "List" }, props, children)
}

/// What a List or Grid shows when it has no rows.
pub fn nothing(screen: &Value, title: &str, message: &str, actions: &[String]) -> Value {
    ui::empty(if screen["grid"] == true { "Grid.EmptyView" } else { "List.EmptyView" }, title, message, actions)
}

/// The app draws only some of the built-in icons; the others are characters here.
pub fn icon(name: &str, tint: &str) -> Value {
    json!({"source": if name.is_ascii() { format!("raycast-{name}") } else { name.to_owned() }, "tintColor": tint})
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

/// A tile of a Grid. `content` is a picture address, or `{"color": "#..."}`.
pub fn tile(id: &str, title: &str, subtitle: &str, content: Value, actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 300);
    let title = if title.is_empty() { "Untitled" } else { &title };
    ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": ui::clean_line(subtitle, 200), "content": content, "actionIds": actions}), vec![])
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    Tags(&'static str, Vec<String>),
    Link(&'static str, String, String),
    Line,
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let node = |fact| match fact {
        Fact::Label(title, value) if !value.trim().is_empty() => {
            Some(ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]))
        }
        Fact::Tags(title, tags) if !tags.is_empty() => {
            let tags = tags.into_iter().map(|text| ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&text, 200)}), vec![]));
            Some(ui::node(&format!("{prefix}.TagList"), json!({"title": title}), tags.collect()))
        }
        Fact::Link(title, text, url) => {
            let url = web::safe_link(&url)?;
            Some(ui::node(&format!("{prefix}.Link"), json!({"title": title, "text": ui::clean_line(&text, 300), "target": url}), vec![]))
        }
        Fact::Line => Some(ui::node(&format!("{prefix}.Separator"), json!({}), vec![])),
        _ => None,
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

/// A markdown table. The cells must be escaped already.
pub fn table(head: &[&str], rows: &[Vec<String>]) -> String {
    let mut out = format!("| {} |\n|{}\n", head.join(" | "), " --- |".repeat(head.len()));
    for row in rows {
        out.push_str(&format!("| {} |\n", row.join(" | ")));
    }
    out.push('\n');
    out
}

/// A picture that stands alone in a text; nothing for an address that is not https.
pub fn picture(url: &str) -> String {
    match web::safe_link(url).filter(|url| url.starts_with("https://")) {
        Some(url) => format!("![]({})", bracket(&url)),
        None => String::new(),
    }
}

/// `[label](target)`, or only the label when the target is not a web link.
pub fn md_link(label: &str, target: &str) -> String {
    let label = ui::escape_markdown(&ui::clean_line(label, 500));
    match web::safe_link(target) {
        Some(url) if !label.is_empty() => format!("[{label}]({})", bracket(&url)),
        _ => label,
    }
}

/// An address that cannot end the brackets of a markdown link.
fn bracket(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('<', "%3C").replace('>', "%3E")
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

/// A Dropdown or TagPicker of (value, title) pairs.
pub fn choice<'a>(kind: &str, id: &str, title: &str, default: Value, options: impl Iterator<Item = (&'a str, String)>) -> Value {
    let mut node = field(kind, id, title, default, json!({}));
    node["children"] = options.map(|(value, title)| ui::node(&format!("Form.{kind}.Item"), json!({"value": value, "title": title}), vec![])).collect();
    node
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Milliseconds since 1970 from RFC 3339, or from such a number itself.
pub fn moment(value: &Value) -> Option<i64> {
    match value {
        Value::Number(_) => value.as_i64(),
        Value::String(raw) => DateTime::parse_from_rfc3339(raw.trim()).ok().map(|at| at.timestamp_millis()),
        _ => None,
    }
}

/// A moment in the user's own time.
pub fn local(ms: i64, format: &str) -> String {
    DateTime::from_timestamp_millis(ms).map(|at| at.with_timezone(&Local).format(format).to_string()).unwrap_or_default()
}

/// The moment behind a date and time typed in the user's own time, such as "2026-12-24 18:30".
/// A date alone means its first minute.
pub fn typed_moment(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.timestamp_millis());
    }
    let time = ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"].iter().find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok());
    let day = typed_day(raw)?;
    let time = time.or_else(|| day.and_hms_opt(0, 0, 0).filter(|_| !raw.contains([' ', 'T'])))?;
    // An hour that a clock change skips does not exist; one that it repeats means the first.
    time.and_local_timezone(Local).earliest().map(|at| at.timestamp_millis())
}

/// A typed date such as "2026-12-24", also when a time follows it.
pub fn typed_day(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    let day = raw.split_once(['T', ' ']).map_or(raw, |(day, _)| day);
    let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    // Services and charts only know years with four digits.
    (1900..=2999).contains(&day.year()).then_some(day)
}

/// Runs `work` for every item,at most `limit` at a time, and answers in the order given.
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
    fn links_cannot_break_out_of_markdown() {
        assert_eq!(md_link("a]b", "https://e.org/x)y"), "[a\\]b](https://e.org/x%29y)");
        assert_eq!(md_link("a", "javascript:alert(1)"), "a");
        assert_eq!(picture("http://e.org/a.png"), "");
        assert_eq!(picture("https://e.org/a.png"), "![](https://e.org/a.png)");
    }

    #[test]
    fn moments() {
        assert_eq!(moment(&json!("1970-01-01T01:00:01+01:00")), Some(1000));
        assert_eq!((moment(&json!(5)), moment(&json!("soon")), moment(&Value::Null)), (Some(5), None, None));
        assert_eq!(local(i64::MAX, "%Y"), "");
        let typed = typed_moment("2026-12-24 18:30").unwrap();
        assert_eq!(local(typed, "%Y-%m-%d %H:%M"), "2026-12-24 18:30");
        assert_eq!(typed_moment("1970-01-01T00:00:01Z"), Some(1000));
        for bad in ["", "tomorrow", "2026-13-01", "2026-12-24 25:00", "99999-01-01", "вчера"] {
            assert_eq!(typed_moment(bad), None, "{bad}");
        }
        assert_eq!(typed_day("2026-12-24T10:00").map(|day| day.to_string()).as_deref(), Some("2026-12-24"));
    }

    #[test]
    fn empty_facts_are_left_out() {
        let page = detail("x", vec![Fact::Label("A", " ".into()), Fact::Link("L", "open".into(), "javascript:1".into())], vec![]);
        assert!(page["metadata"].is_null());
        let page = detail("x", vec![Fact::Label("A", "1".into()), Fact::Line, Fact::Tags("T", vec!["t".into()])], vec![]);
        assert_eq!(page["metadata"]["children"].as_array().map(Vec::len), Some(3));
    }
}
