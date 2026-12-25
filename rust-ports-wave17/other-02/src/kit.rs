//! What the extensions share: a stack of screens, forms, rows and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request.
//!
//! `screen["search"]` says who searches: absent for the app itself, "here" for the rows a screen
//! already holds (see `visible`), "remote" when every change of the text is a new request.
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
    /// Fetch again.
    Changed(String),
    /// Open another screen. An empty message says nothing.
    Push(Value, String),
    /// Leave this screen.
    Done(String),
    /// Leave the command and go back to the start of Tezbar.
    Left(String),
}

pub trait App: Sync {
    fn home(&self, command: &str) -> Value;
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

fn fault_page(screen: &Value, view: &mut View) -> (String, Value) {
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
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], props(screen, "Search", false))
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
    let (title, mut root) = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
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
            state["stack"] = json!([app.home(command)]);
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
            if screen["search"] == "here" {
                screen["shown"] = json!(shown(&screen) + ROWS);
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
        "push" => After::Push(data, String::new()),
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
            said
        }
        After::Push(screen, said) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, payload, state).await;
            said
        }
        After::Done(said) => {
            pop(state);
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

pub async fn copy_text(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

/// Pastes into the program underneath.
pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
}

/// The text on the clipboard; empty when there is none.
pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await?;
    Ok(reply.as_str().unwrap_or(text(&reply, "text")).to_owned())
}

/// Opens a file with its usual program.
pub async fn open_file(ctx: &ExtensionContext, path: &str) -> Result<(), String> {
    ui::checked(sdk::open(ctx, path).await?, "Tezbar could not open the file").map(|_| ())
}

/// The JSON of a good answer, or what went wrong in words. `service` starts the sentences.
pub fn judge(reply: &web::Reply, service: &str) -> Result<Value, Fault> {
    let (title, message) = match reply.status {
        200..=299 => {
            return reply.json().map_err(|_| Fault::titled("Unreadable Answer", format!("{service} sent something that is not valid JSON. Try again later.")));
        }
        401 => ("Not Signed In", format!("{service} did not accept the key.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {}). Try again later.", reply.status)),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Err(Fault { status: reply.status, ..Fault::titled(title, message) })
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

fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().map_or(ROWS, |n| n as usize)
}

/// The rows of a screen that searches "here": those with every word of the query in the text that
/// `words` gives, as many as the user scrolled to, and whether there are more.
pub fn visible<'a>(screen: &Value, rows: impl Iterator<Item = &'a Value>, words: impl Fn(&Value) -> String) -> (Vec<&'a Value>, bool) {
    let query = text(screen, "query").to_lowercase();
    let query: Vec<&str> = query.split_whitespace().collect();
    let limit = shown(screen);
    let mut found: Vec<&Value> = rows
        .filter(|row| {
            let text = if query.is_empty() { String::new() } else { words(row).to_lowercase() };
            query.iter().all(|word| text.contains(word))
        })
        .take(limit + 1)
        .collect();
    let more = found.len() > limit;
    found.truncate(limit);
    (found, more)
}

/// The properties of a List or Grid that searches itself.
pub fn props(screen: &Value, placeholder: &str, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"),
        "searchBarPlaceholder": placeholder, "pagination": {"hasMore": more},
    })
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
        "book" => "▥",
        "bolt" => "⚡",
        "code" => "‹›",
        "hourglass" => "⧗",
        "info" => "ⓘ",
        "key" => "⚿",
        "megaphone" => "◁",
        "pause" => "‖",
        "play" => "▶",
        "question" => "?",
        "quiz" => "◆",
        "text" => "T",
        "wrench" => "⚒",
        _ => return json!({"source": format!("raycast-{name}"), "tintColor": tint}),
    };
    json!({"source": glyph, "tintColor": tint})
}

#[derive(Default)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub actions: Vec<String>,
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 300);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &ui::clean_line(self.subtitle, 300), None, self.actions);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let shown = |a: &Value| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty());
        item["props"]["accessories"] = self.accessories.into_iter().filter(shown).collect();
        item
    }
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// A section, or nothing when it has no rows.
pub fn section(title: &str, subtitle: &str, rows: Vec<Value>) -> Option<Value> {
    (!rows.is_empty()).then(|| ui::node("List.Section", json!({"title": ui::clean_line(title, 200), "subtitle": subtitle}), rows))
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    Tags(&'static str, Vec<(String, &'static str)>),
    Link(&'static str, &'static str, String),
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let node = |fact| match fact {
        Fact::Label(title, value) if !value.trim().is_empty() => {
            Some(ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]))
        }
        Fact::Tags(title, tags) if !tags.is_empty() => {
            let tags = tags.into_iter().map(|(text, color)| ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&text, 200), "color": color}), vec![]));
            Some(ui::node(&format!("{prefix}.TagList"), json!({"title": title}), tags.collect()))
        }
        Fact::Link(title, text, url) => {
            let url = web::safe_link(&url)?;
            Some(ui::node(&format!("{prefix}.Link"), json!({"title": title, "text": text, "target": url}), vec![]))
        }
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
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 16_000)}), vec![]);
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

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A field that calls back at every change; its route keeps one id, so no change is lost.
pub fn live(view: &mut View, verb: &str) -> String {
    view.routes.insert(verb.into(), json!({"verb": verb, "data": null}));
    verb.into()
}

/// A form field. The app keeps what was typed when a form is drawn again.
pub fn field(kind: &str, id: &str, title: &str, default: Value, extra: Value) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": default});
    for (name, value) in extra.as_object().into_iter().flatten() {
        props[name] = value.clone();
    }
    ui::node(&format!("Form.{kind}"), props, vec![])
}

/// A dropdown of (value, title) pairs.
pub fn dropdown<'a>(id: &str, title: &str, default: &str, options: impl Iterator<Item = (&'a str, &'a str)>) -> Value {
    let mut node = field("Dropdown", id, title, json!(default), json!({}));
    node["children"] = options.map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![])).collect();
    node
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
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
        assert_eq!(seen(json!({"shown": 200})), (200, true));
        assert_eq!(seen(json!({"shown": 300})), (250, false));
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
        assert_eq!((setting(&payload, "c"), key(&payload, "c"), key(&payload, "d")), (Some("ключ"), None, Some("k1")));
    }

    #[test]
    fn empty_facts_are_left_out() {
        let page = detail("x", vec![Fact::Label("A", " ".into()), Fact::Link("L", "open", "javascript:1".into())], vec![]);
        assert!(page["metadata"].is_null());
        let page = detail("x", vec![Fact::Label("A", "1".into()), Fact::Tags("T", vec![("t".into(), "red")])], vec![]);
        assert_eq!(page["metadata"]["children"].as_array().map(Vec::len), Some(2));
    }
}
