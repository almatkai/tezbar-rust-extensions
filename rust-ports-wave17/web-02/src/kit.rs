//! What the extensions share: a stack of screens, rows, tiles, forms and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` is "remote" when every change of the text is a new request, and "here" when
//! `draw` narrows the rows itself. `screen["grid"]` is true when the screen draws tiles.
use chrono::{DateTime, Datelike, Local, NaiveDate};
use serde_json::{json, Map, Value};
use std::{
    future::Future,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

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

/// For places that can only say one sentence.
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
    Stay,
    Redraw,
    Reload,
    Said(String),
    /// Fetch again, then say it.
    Changed(String),
    /// Leave this screen, fetch the one below again, then say it.
    Done(String),
    /// Open another screen.
    Push(Value),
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
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).filter(|s| s.is_object()).cloned().unwrap_or(json!({}))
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
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 2000));
            put(state, screen);
            if remote {
                // The next letter cancels this call, so a word typed at once is one request.
                tokio::time::sleep(Duration::from_millis(280)).await;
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
        "back" => {
            pop(state);
            // Something below was changed from a screen above it.
            if state["stale"].take() == true { After::Reload } else { After::Redraw }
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
        After::Changed(said) => {
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            said
        }
        After::Done(said) => {
            pop(state);
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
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

/// Asks before something that others see or that cannot be undone. The command needs a time limit
/// of three minutes.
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

/// Asks the AI that the user has set up in Tezbar.
pub async fn ask_ai(ctx: &ExtensionContext, prompt: &str) -> Result<String, Fault> {
    let reply = ctx
        .host("host.ai.ask", json!({"prompt": prompt, "options": {"creativity": "low"}}))
        .await
        .map_err(|_| Fault::titled("No Answer From the AI", "Check that an AI is set up in the settings of Tezbar, then try again."))?;
    let answer = reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().trim();
    if answer.is_empty() {
        return Err(Fault::titled("No Answer From the AI", "The answer was empty. Try again."));
    }
    Ok(ui::bounded(answer, 60_000))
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
        401 => ("Not Signed In", format!("{service} did not accept the key or the sign-in.")),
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

/// The list under `name`. A service that leaves out an empty list sends an object without it.
pub fn rows(answer: &Value, name: &str, service: &str) -> Result<Vec<Value>, Fault> {
    match &answer[name] {
        Value::Array(rows) => Ok(rows.clone()),
        Value::Null if answer.is_object() => Ok(vec![]),
        _ => Err(unreadable(service)),
    }
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// A setting on one line, or `None` when it is empty.
pub fn setting<'a>(preferences: &'a Value, name: &str) -> Option<&'a str> {
    let value = text(preferences, name).trim();
    (!value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)).then_some(value)
}

/// A key or a client id that is safe to send in a header.
pub fn printable(value: &str) -> bool {
    !value.is_empty() && value.len() <= 2000 && value.bytes().all(|b| b.is_ascii_graphic())
}

pub fn random_hex(bytes: usize) -> Result<String, String> {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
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

/// Like `show`, for use inside markdown.
pub fn md(value: &Value) -> String {
    ui::escape_markdown(&show(value))
}

/// The start of a text, cut between characters.
pub fn cut(value: &str, characters: usize) -> String {
    let mut short: String = value.chars().take(characters).collect();
    if short.len() < value.len() {
        short.truncate(short.trim_end().len());
        short.push('…');
    }
    short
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

/// Whether every word of the query is in the text.
pub fn matches(query: &str, hay: &str) -> bool {
    let hay = hay.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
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
            "id": self.id, "title": title, "subtitle": ui::clean_line(self.subtitle, 400), "icon": self.icon,
            "accessories": extras, "actionIds": self.actions,
        });
        ui::node("List.Item", props, vec![])
    }
}

/// A tile of a Grid. `content` is a picture address, or an icon.
pub fn tile(id: &str, title: &str, subtitle: &str, content: Value, actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 300);
    let title = if title.is_empty() { "Untitled" } else { &title };
    ui::node("Grid.Item", json!({"id": id, "title": title, "subtitle": ui::clean_line(subtitle, 200), "content": content, "actionIds": actions}), vec![])
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    Tags(&'static str, Vec<String>),
    Link(&'static str, String),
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
        Fact::Link(title, url) => {
            let url = web::safe_link(&url)?;
            Some(ui::node(&format!("{prefix}.Link"), json!({"title": title, "text": ui::clean_line(&url, 300), "target": url}), vec![]))
        }
        Fact::Line => Some(ui::node(&format!("{prefix}.Separator"), json!({}), vec![])),
        _ => None,
    };
    facts.into_iter().filter_map(node).collect()
}

/// A Detail, with a panel at its side when there are facts.
pub fn detail(markdown: &str, facts: Vec<Fact>, actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 1_500_000), "actionIds": actions}), vec![]);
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

/// The address of a picture from outside: https only.
pub fn picture(url: &Value) -> Option<String> {
    web::safe_link(url.as_str()?).filter(|url| url.starts_with("https://"))
}

/// An address that cannot end the brackets of a markdown link.
pub fn bracket(url: &str) -> String {
    url.replace('(', "%28").replace(')', "%29").replace(' ', "%20").replace('<', "%3C").replace('>', "%3E")
}

/// Text from outside in a code block that the text itself cannot end.
pub fn code_block(language: &str, body: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in body.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{}\n{fence}\n", ui::bounded(body, 1_000_000).trim_end())
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    shortcut(view, &["cmd"], "r");
    id
}

/// The shortcut of the action added last.
pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A form field. A value typed before a failed attempt and its error come back from `screen`.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: Value, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let mut props = Map::new();
    props.insert("id".into(), json!(id));
    props.insert("title".into(), json!(title));
    props.insert("defaultValue".into(), if typed.is_null() { default } else { typed.clone() });
    if let Some(error) = screen["errors"][id].as_str() {
        props.insert("error".into(), json!(error));
    }
    let mut children = vec![];
    for (name, value) in extra.as_object().into_iter().flatten() {
        if name == "options" {
            let item = format!("Form.{kind}.Item");
            children = array(value).iter().map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![])).collect();
        } else {
            props.insert(name.clone(), value.clone());
        }
    }
    ui::node(&format!("Form.{kind}"), Value::Object(props), children)
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect::<Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

/// The moment of an RFC 3339 text in the user's own time.
pub fn moment(value: &Value) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(value.as_str()?.trim()).ok().map(|at| at.with_timezone(&Local))
}

/// A typed date such as "2026-12-24", also when a time follows it.
pub fn typed_day(raw: &str) -> Option<NaiveDate> {
    let raw = raw.trim();
    let day = raw.split_once(['T', ' ']).map_or(raw, |(day, _)| day);
    let day = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    (1900..=2999).contains(&day.year()).then_some(day)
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

/// Blocking work, away from the thread that answers the app.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work was interrupted".to_owned())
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
        let deep = "[".repeat(200_000);
        assert!(judge(&reply(200, &deep), "It").is_err());
    }

    #[test]
    fn a_missing_list_is_empty_and_a_wrong_one_is_an_error() {
        assert_eq!(rows(&json!({}), "a", "It"), Ok(vec![]));
        assert_eq!(rows(&json!({"a": [1]}), "a", "It"), Ok(vec![json!(1)]));
        for bad in [json!([]), json!("x"), json!({"a": "x"}), Value::Null] {
            assert!(rows(&bad, "a", "It").is_err(), "{bad}");
        }
    }

    #[test]
    fn texts_are_cut_between_characters() {
        assert_eq!((cut("Привет 👋 мир", 8), cut("Привет", 6), cut("", 3)), ("Привет 👋…".into(), "Привет".into(), String::new()));
        assert_eq!([0, 999, 1234, 1_234_567].map(grouped), ["0", "999", "1,234", "1,234,567"]);
        assert!(matches("мир А", "Привет Мир a а") && !matches("мир нет", "Мир") && matches(" ", ""));
    }

    #[test]
    fn code_cannot_leave_its_block() {
        assert_eq!(code_block("diff", "a\n"), "```diff\na\n```\n");
        assert_eq!(code_block("", "```\n# x"), "````\n```\n# x\n````\n");
    }

    #[test]
    fn settings_and_addresses() {
        let preferences = json!({"a": " x ", "b": "", "e": "a\nb"});
        assert_eq!([setting(&preferences, "a"), setting(&preferences, "b"), setting(&preferences, "e"), setting(&preferences, "f")], [Some("x"), None, None, None]);
        assert!(printable("abc-1") && !printable("a b") && !printable("ключ") && !printable(""));
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
        assert_eq!(picture(&json!("http://e.org/a.png")), None);
        assert_eq!(picture(&json!("https://e.org/a.png")).as_deref(), Some("https://e.org/a.png"));
        assert_eq!(picture(&json!("data:text/html,x")), None);
    }

    #[test]
    fn a_failed_form_keeps_its_input() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn days() {
        assert_eq!(typed_day("2026-12-24T10:00").map(|day| day.to_string()).as_deref(), Some("2026-12-24"));
        for bad in ["", "tomorrow", "2026-13-01", "99999-01-01", "вчера"] {
            assert_eq!(typed_day(bad), None, "{bad}");
        }
        assert!(moment(&json!("2026-01-01T00:00:00Z")).is_some() && moment(&json!("soon")).is_none() && moment(&Value::Null).is_none());
    }
}
