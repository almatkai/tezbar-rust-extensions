//! What the extensions share: a stack of screens, rows, forms and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` says who searches: absent for the app itself, "here" for the rows a screen
//! already holds (see `visible`), "remote" when every change of the text is a new request.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{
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

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw, with a success message.
    Said(String),
    /// Open another screen.
    Push(Value),
}

pub trait App: Sync {
    fn home(&self, command: &str, payload: &Value) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The title and the root node.
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    /// Everything that is not a link, a copy or another screen.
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
    /// Takes over what a background task found; true when the screen changed.
    fn tick(&self, _screen: &mut Value) -> bool {
        false
    }
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).filter(|screen| screen.is_object()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    let mut screen = top(state);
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
    if let (Some(menu), Some(props)) = (menu, root["props"].as_object_mut()) {
        props.insert("searchBarAccessory".into(), menu);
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
            if !screen["search"].is_string() {
                return Ok(sdk::unchanged());
            }
            let remote = screen["search"] == "remote";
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
            if screen["fault"].is_object() || screen["search"] != "here" {
                return Ok(sdk::unchanged());
            }
            screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
            put(state, screen);
        }
        "extension:refresh-session" => {
            let mut screen = top(state);
            if screen["fault"].is_object() || !app.tick(&mut screen) {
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
    let after = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, text(&data, "text"), text(&data, "said")).await,
        "settings" => return open_settings(ctx).await,
        "back" => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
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
    };
    let reply = draw(app, state);
    Ok(if said.is_empty() { reply } else { with_toast(reply, &said, "", true) })
}

async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

/// Pastes into the program underneath.
pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
}

/// The JSON of a good answer, or what went wrong. `service` starts the sentences.
pub fn judge(reply: &web::Reply, service: &str) -> Result<Value, Fault> {
    accept(reply, service)?;
    reply.json().map_err(|_| unreadable(service))
}

/// Refuses every answer that is not a success.
pub fn accept(reply: &web::Reply, service: &str) -> Result<(), Fault> {
    let status = reply.status;
    let (title, message) = match status {
        200..=299 => return Ok(()),
        401 => ("Not Signed In", format!("{service} did not accept the key.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not have this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {status}). Try again later.")),
        _ => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Err(Fault { status, ..Fault::titled(title, message) })
}

pub fn unreadable(service: &str) -> Fault {
    Fault::titled("Unreadable Answer", format!("{service} sent something this extension cannot read. Try again later."))
}

/// Fetches JSON without any credentials.
pub async fn fetch(url: &str, service: &str) -> Result<Value, Fault> {
    judge(&web::Request::get(url).follow().send().await?, service)
}

/// Fetches a text of at most `limit` bytes without any credentials.
pub async fn fetch_text(url: &str, service: &str, limit: usize) -> Result<String, Fault> {
    let reply = web::Request::get(url).follow().limit(limit).timeout(25).send().await?;
    accept(&reply, service)?;
    Ok(reply.text())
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

/// Text from outside on one line, of a harmless length.
pub fn line(value: &Value) -> String {
    ui::clean_line(value.as_str().unwrap_or_default(), 1000)
}

/// Is this safe as one part of an address or of a command line?
pub fn plain_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 214 && name != "." && name != ".." && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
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

/// The properties of a List that searches itself.
pub fn props(screen: &Value, placeholder: &str, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"),
        "searchBarPlaceholder": placeholder, "pagination": {"hasMore": more},
    })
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
    /// More words that find the row.
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 400);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let extras: Vec<Value> = self.extras.iter().filter(|text| !text.trim().is_empty()).map(|text| json!({"text": ui::clean_line(text, 300)})).collect();
        let props = json!({
            "id": self.id, "title": title, "subtitle": ui::clean_line(self.subtitle, 300), "icon": self.icon,
            "accessories": extras, "keywords": self.keywords, "actionIds": self.actions,
        });
        ui::node("List.Item", props, vec![])
    }
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    /// Texts, each with a colour or an empty string.
    Tags(&'static str, Vec<(String, String)>),
    Link(String, String, String),
    Line,
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let node = |fact| match fact {
        Fact::Label(title, value) if !value.trim().is_empty() => {
            Some(ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]))
        }
        Fact::Tags(title, tags) if !tags.is_empty() => {
            let tag = |(text, colour): (String, String)| {
                let colour = if colour.is_empty() { Value::Null } else { json!(colour) };
                ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&text, 200), "color": colour}), vec![])
            };
            Some(ui::node(&format!("{prefix}.TagList"), json!({"title": title}), tags.into_iter().map(tag).collect()))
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
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 10_000)}), vec![]);
    let nodes = metadata(prefix, facts);
    if !nodes.is_empty() {
        panel["metadata"] = ui::node(prefix, json!({}), nodes);
    }
    item["children"] = json!([panel]);
}

/// Code in a fence that the code itself cannot close.
pub fn fenced(language: &str, code: &str) -> String {
    let (mut longest, mut run) = (0, 0);
    for c in code.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{code}\n{fence}")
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

/// A menu of (value, title) pairs under headlines; an empty headline means none.
pub fn choices(view: &mut View, tooltip: &str, chosen: &str, groups: Vec<(&str, Vec<(String, String)>)>) -> Value {
    let mut children = vec![];
    for (headline, options) in groups {
        let options: Vec<Value> = options.iter().map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
        if headline.is_empty() {
            children.extend(options);
        } else {
            children.push(ui::node("List.Dropdown.Section", json!({"title": headline}), options));
        }
    }
    let id = view.callback("choose", Value::Null);
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": chosen, "actionId": id}), children)
}

/// A form field. The app keeps what was typed when a form is drawn again under the same id.
pub fn field(kind: &str, id: &str, title: &str, default: &str, placeholder: &str) -> Value {
    ui::node(&format!("Form.{kind}"), json!({"id": id, "title": title, "defaultValue": default, "placeholder": placeholder}), vec![])
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

/// A number with commas between the thousands.
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A number in short: 950, 1.2K, 34K, 5.6M.
pub fn compact(number: u64) -> String {
    let mut size = 1u128;
    for sign in ["", "K", "M", "B", "T"] {
        let rounded = |times: u128| (u128::from(number) * times + size / 2) / size;
        let (whole, tenths) = (rounded(1), rounded(10));
        // 999,950 is already 1M, not 1000K.
        if whole < 1000 {
            return if tenths < 100 && tenths % 10 != 0 { format!("{}.{}{sign}", tenths / 10, tenths % 10) } else { format!("{whole}{sign}") };
        }
        size *= 1000;
    }
    grouped(number)
}

pub fn moment(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim()).ok().map(|at| at.with_timezone(&Utc))
}

/// How long ago something was, in words.
pub fn ago(raw: &str, now: DateTime<Utc>) -> String {
    let Some(minutes) = moment(raw).map(|at| now.signed_duration_since(at).num_minutes()) else { return "unknown".into() };
    let (count, unit) = match minutes {
        ..=0 => return "just now".into(),
        1..=59 => (minutes, "minute"),
        60..=1439 => (minutes / 60, "hour"),
        1440..=43_199 => (minutes / 1440, "day"),
        43_200..=525_599 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// Changes one entry of the extension's private file and answers with its new value.
pub async fn change(ctx: &ExtensionContext, entry: &'static str, work: impl FnOnce(Value) -> Value + Send + 'static) -> Result<Value, Fault> {
    let edit = move |store: &mut Value| {
        let store = store.as_object_mut().ok_or("The saved file is damaged")?;
        let old = store.remove(entry).unwrap_or_default();
        store.insert(entry.into(), work(old));
        Ok(())
    };
    Ok(sdk::update_store(ctx, "saved", edit).await?[entry].take())
}

/// One entry of the private file; nothing when the file cannot be read.
pub async fn saved(ctx: &ExtensionContext, entry: &str) -> Value {
    sdk::read_store(ctx, "saved").await.map(|store| store[entry].clone()).unwrap_or_default()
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
            let (found, more) = visible(&screen, rows.iter(), line);
            (found.len(), more)
        };
        assert_eq!(seen(json!({})), (100, true));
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
    fn numbers_are_short() {
        for (number, short) in [
            (0, "0"), (999, "999"), (1000, "1K"), (1234, "1.2K"), (9_949, "9.9K"), (9_950, "10K"), (12_345, "12K"),
            (999_499, "999K"), (999_950, "1M"), (5_600_000, "5.6M"), (10_324_028_722, "10B"),
        ] {
            assert_eq!(compact(number), short, "{number}");
        }
        assert!(!compact(u64::MAX).is_empty());
        assert_eq!((grouped(0), grouped(1_234_567)), ("0".into(), "1,234,567".into()));
    }

    #[test]
    fn times_are_told_in_words() {
        let now = moment("2026-12-25T12:00:00Z").unwrap();
        for (raw, words) in [
            ("2026-12-25T11:59:00Z", "1 minute ago"), ("2026-12-25T09:00:00Z", "3 hours ago"), ("2026-12-01T12:00:00Z", "24 days ago"),
            ("2026-06-25T12:00:00Z", "6 months ago"), ("2020-01-01T00:00:00Z", "6 years ago"), ("2030-01-01T00:00:00Z", "just now"), ("soon", "unknown"), ("", "unknown"),
        ] {
            assert_eq!(ago(raw, now), words, "{raw}");
        }
    }

    #[test]
    fn code_cannot_leave_its_fence() {
        assert_eq!(fenced("html", "<b>"), "```html\n<b>\n```");
        assert_eq!(fenced("", "a ```` b"), "`````\na ```` b\n`````");
    }

    #[test]
    fn names_are_one_part_of_a_path() {
        assert!(plain_name("alert-dialog") && plain_name("linear.app"));
        for bad in ["", "..", "a/b", "a b", "ключ", "a&b", "a\\b"] {
            assert!(!plain_name(bad), "{bad}");
        }
    }

    #[test]
    fn empty_facts_are_left_out() {
        let page = detail("x", vec![Fact::Label("A", " ".into()), Fact::Link("L".into(), "open".into(), "javascript:1".into())], vec![]);
        assert!(page["metadata"].is_null());
        let page = detail("x", vec![Fact::Label("A", "1".into()), Fact::Line, Fact::Tags("T", vec![("t".into(), String::new())])], vec![]);
        assert_eq!(page["metadata"]["children"].as_array().map(Vec::len), Some(3));
    }
}
