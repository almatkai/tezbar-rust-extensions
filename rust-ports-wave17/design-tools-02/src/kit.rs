//! What the extensions share: a stack of screens, tiles, forms and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` says who searches: absent for the app itself, "here" when `draw` narrows the
//! rows of the screen, "remote" when every change of the text calls `load` again.
//! `screen["grid"]` is true when the screen draws tiles instead of rows.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use std::{
    future::Future,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

/// Where the files of the original extensions are, at the revision these ports were made from.
pub const UPSTREAM: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions";

/// The colours of drawings that follow the theme of the app: on light and on dark.
pub const INK: [&str; 2] = ["#1f2328", "#f0f3f6"];

/// The app refuses views above 2 MB; drawings are most of it.
pub const BUDGET: usize = 1_400_000;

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
    pub link: Option<(&'static str, &'static str)>,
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

    pub fn link(mut self, label: &'static str, url: &'static str) -> Self {
        self.link = Some((label, url));
        self
    }

    fn json(&self) -> Value {
        let link = self.link.map(|(label, url)| json!([label, url]));
        json!({"title": self.title, "message": self.message, "settings": self.settings, "link": link})
    }
}

/// What to do after an action. The text is a success message.
pub enum After {
    Redraw,
    Reload,
    Said(String),
    /// Open another screen.
    Push(Value),
    /// Leave this screen, then say it.
    Return(String),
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
    /// The user comes back to a screen: takes over what a screen above it may have saved, without
    /// asking a service again.
    fn resume(&self, _ctx: &ExtensionContext, _payload: &Value, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        async { Ok(()) }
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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    let mut screen = top(state);
    screen["appending"] = json!(false);
    screen["fault"] = match app.load(ctx, payload, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

/// Leaves the screen on top.
async fn pop<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
    }
    let mut screen = top(state);
    // What was shown before is still right when nothing can be read.
    if app.resume(ctx, payload, &mut screen).await.is_ok() {
        put(state, screen);
    }
}

fn fault_page(screen: &Value, has_menu: bool, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    // A screen can name its own word for "try again", for work that is not a mere reading.
    let mut ids = vec![view.action(screen["retry"].as_str().unwrap_or("Refresh"), "refresh", Value::Null)];
    shortcut(view, &["cmd"], "r");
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
    if let Some(menu) = menu {
        root["props"]["searchBarAccessory"] = menu;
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
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 1000));
            put(state, screen);
            if remote {
                // The next letter cancels this call, so a word typed at once is one request.
                tokio::time::sleep(Duration::from_millis(250)).await;
                load(app, ctx, payload, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["fault"].is_object() || screen["more"] != true {
                return Ok(sdk::unchanged());
            }
            screen["appending"] = json!(true);
            if let Err(fault) = app.load(ctx, payload, &mut screen).await {
                return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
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
    let after = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, text(&data, "text"), text(&data, "said")).await,
        "settings" => return open_settings(ctx).await,
        "back" => After::Return(String::new()),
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
        After::Return(said) => {
            pop(app, ctx, payload, state).await;
            said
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

/// Asks before something that cannot be undone. The command needs a time limit of three minutes.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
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

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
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

pub fn count(value: &Value) -> usize {
    value.as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
}

/// Any JSON scalar as one line of text; also for ids, which may be numbers or strings.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 1000),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// A whole number with a comma between thousands.
pub fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// "1 icon", "2 icons".
pub fn plural(count: usize, thing: &str) -> String {
    format!("{count} {thing}{}", if count == 1 { "" } else { "s" })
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

/// One of the icons that the app draws itself.
pub fn icon(name: &str, tint: &str) -> Value {
    json!({"source": format!("raycast-{name}"), "tintColor": tint})
}

/// A row. Empty extras are left out.
pub fn row(id: &str, title: &str, subtitle: &str, icon: Value, extras: &[String], actions: Vec<String>) -> Value {
    let extras: Vec<Value> = extras.iter().filter(|text| !text.trim().is_empty()).map(|text| json!({"text": ui::clean_line(text, 300)})).collect();
    let props = json!({
        "id": id, "title": named(title), "subtitle": ui::clean_line(subtitle, 400), "icon": icon,
        "accessories": extras, "actionIds": actions,
    });
    ui::node("List.Item", props, vec![])
}

/// A tile of a Grid. `content` is a picture or an icon.
pub fn tile(id: &str, title: &str, subtitle: &str, content: Value, actions: Vec<String>) -> Value {
    ui::node("Grid.Item", json!({"id": id, "title": named(title), "subtitle": ui::clean_line(subtitle, 200), "content": content, "actionIds": actions}), vec![])
}

fn named(title: &str) -> String {
    let title = ui::clean_line(title, 300);
    if title.is_empty() { "Untitled".into() } else { title }
}

pub fn section(title: &str, subtitle: &str, tiles: Vec<Value>) -> Value {
    ui::node("Grid.Section", json!({"title": title, "subtitle": subtitle}), tiles)
}

/// A drawing as an address that carries the drawing itself.
pub fn svg_uri(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

/// The picture of a tile: one drawing for light themes and one for dark ones.
pub fn themed(light: &str, dark: &str, tooltip: &str) -> Value {
    json!({"value": {"source": {"light": svg_uri(light), "dark": svg_uri(dark)}}, "tooltip": tooltip})
}

/// One line of the panel beside a Detail.
pub enum Fact {
    Label(String, String),
    /// Words with a colour each, or "" for the usual one.
    Tags(String, Vec<(String, &'static str)>),
    Link(&'static str, String),
    Line,
}

pub fn label(title: &str, value: String) -> Fact {
    Fact::Label(title.into(), value)
}

/// A Detail, with a panel at its side when there are facts. Empty values are left out.
pub fn detail(markdown: &str, facts: Vec<Fact>, actions: Vec<String>) -> Value {
    let node = |fact| match fact {
        Fact::Label(title, value) if !value.trim().is_empty() => {
            Some(ui::node("Detail.Metadata.Label", json!({"title": ui::clean_line(&title, 200), "text": ui::clean_line(&value, 1000)}), vec![]))
        }
        Fact::Tags(title, tags) if !tags.is_empty() => {
            let tags = tags.into_iter().map(|(text, color)| {
                let props = json!({"text": ui::clean_line(&text, 200)});
                ui::node("Detail.Metadata.TagList.Item", if color.is_empty() { props } else { also(props, "color", color) }, vec![])
            });
            Some(ui::node("Detail.Metadata.TagList", json!({"title": ui::clean_line(&title, 200)}), tags.collect()))
        }
        Fact::Link(title, url) => {
            let url = web::safe_link(&url)?;
            Some(ui::node("Detail.Metadata.Link", json!({"title": title, "text": "Open in Browser", "target": url}), vec![]))
        }
        Fact::Line => Some(ui::node("Detail.Metadata.Separator", json!({}), vec![])),
        _ => None,
    };
    let nodes: Vec<Value> = facts.into_iter().filter_map(node).collect();
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 1_000_000), "actionIds": actions}), vec![]);
    if !nodes.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The address of a picture from outside: https only.
pub fn picture(url: &Value) -> Option<String> {
    web::safe_link(url.as_str()?).filter(|url| url.starts_with("https://"))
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
pub fn bracket(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('<', "%3C").replace('>', "%3E")
}

/// The shortcut of the action added last.
pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

/// An action under a heading of the action panel.
pub fn grouped_action(view: &mut View, group: &str, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["section"] = json!(group);
    }
    id
}

/// An action that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// The menu beside the search field, in groups of (value, title).
pub fn menu(view: &mut View, tooltip: &str, selected: &str, verb: &str, groups: &[(&str, Vec<(String, String)>)]) -> Value {
    let id = view.callback(verb, Value::Null);
    let item = |(value, title): &(String, String)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let group = |(title, items): &(&str, Vec<_>)| ui::node("List.Dropdown.Section", json!({"title": title}), items.iter().map(item).collect());
    let groups = groups.iter().filter(|(_, items)| !items.is_empty()).map(group).collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": id}), groups)
}

/// What was chosen in a menu, or typed into a field with its own action.
pub fn chosen(payload: &Value) -> &str {
    text(&payload["formValues"], "value")
}

/// A form field. A value typed before a failed attempt and its error come back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, extra: Value) -> Value {
    let mut props = Map::new();
    props.insert("id".into(), json!(id));
    props.insert("title".into(), json!(title));
    props.extend(extra.as_object().cloned().unwrap_or_default());
    if let Some(typed) = screen["values"].get(id) {
        props.insert("defaultValue".into(), typed.clone());
    }
    if let Some(error) = screen["errors"][id].as_str() {
        props.insert("error".into(), json!(error));
    }
    ui::node(&format!("Form.{kind}"), Value::Object(props), vec![])
}

/// Keeps what was typed and says which field is wrong.
pub fn invalid(screen: &mut Value, payload: &Value, field: &str, error: &str) -> Fault {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = json!({field: error});
    Fault::titled("Check the Form", error)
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
    ui::bounded(out.trim_end(), 200_000)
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
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(&reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(&reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
        // Nothing can be nested so deeply that reading it ends the program.
        assert!(judge(&reply(200, &"[".repeat(200_000)), "It").is_err());
    }

    #[test]
    fn settings_and_addresses() {
        let payload = json!({"preferences": {"a": " x y ", "b": "", "c": "ключ", "d": "k1", "e": "a\nb"}});
        assert_eq!((setting(&payload, "a"), key(&payload, "a")), (Some("x y"), None));
        assert_eq!((setting(&payload, "b"), setting(&payload, "e"), setting(&payload, "none")), (None, None, None));
        assert_eq!((key(&payload, "c"), key(&payload, "d")), (None, Some("k1")));
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
        assert_eq!(picture(&json!("http://e.org/a.png")), None);
        assert_eq!(picture(&json!("data:text/html,x")), None);
        assert_eq!(picture(&json!("https://e.org/a.png")).as_deref(), Some("https://e.org/a.png"));
    }

    #[test]
    fn numbers_in_sentences() {
        assert_eq!([0, 999, 1234, 1_234_567].map(grouped), ["0", "999", "1,234", "1,234,567"]);
        assert_eq!([0, 1, 2].map(|n| plural(n, "icon")), ["0 icons", "1 icon", "2 icons"]);
        assert_eq!((count(&json!(3)), count(&json!(-3)), count(&json!("x"))), (3, 0, 0));
    }

    #[test]
    fn links_cannot_break_out_of_markdown() {
        assert_eq!(md_link("a]b", "https://e.org/x)y"), "[a\\]b](https://e.org/x%29y)");
        assert_eq!(md_link("a", "javascript:alert(1)"), "a");
    }

    #[test]
    fn foreign_markdown_loads_nothing() {
        assert_eq!(tame("a <img src=x> ![p](https://x)\n```rs\nVec<u8> ![a](b)\n```\n<b>"), "a \\<img src=x> ! [p](https://x)\n```rs\nVec<u8> ! [a](b)\n```\n\\<b>");
        assert!(!tame("```\n~~~\n![a](b)\n```\n![c](d)").contains("!["));
    }

    #[test]
    fn a_failed_form_keeps_its_input() {
        let mut screen = json!({});
        assert_eq!(field("TextField", "name", "Name", &screen, json!({"defaultValue": "d"}))["props"]["defaultValue"], "d");
        let fault = invalid(&mut screen, &json!({"formValues": {"name": "x"}}), "name", "Bad");
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "name", "Name", &screen, json!({"defaultValue": "d", "placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "name", "title": "Name", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn empty_facts_are_left_out() {
        assert!(detail("x", vec![label("A", " ".into()), Fact::Link("L", "javascript:1".into())], vec![])["metadata"].is_null());
        let page = detail("x", vec![label("A", "1".into()), Fact::Line, Fact::Tags("T".into(), vec![("t".into(), "")])], vec![]);
        assert_eq!(array(&page["metadata"]["children"]).len(), 3);
    }
}
