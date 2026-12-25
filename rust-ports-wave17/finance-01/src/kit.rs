//! What the extensions share: a stack of screens, forms, questions and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use serde_json::{json, Map, Value};
use std::{future::Future, time::{Duration, Instant}};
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
    /// Leave this screen, refresh the one below and show a success message there. On the first
    /// screen of a command it stays and starts again.
    Done(String, String),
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
    /// Fetches what `screen` shows. `screen["searching"]` is true when only the query changed.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The user scrolled to the end of a list that said it has more.
    fn more(&self, _ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        let shown = limit(screen);
        set(screen, "limit", json!(shown + ROWS));
        async { Ok(()) }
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

/// Sets one entry of an object. Anything that is not an object becomes one.
pub fn set(target: &mut Value, name: &str, value: Value) {
    if !target.is_object() {
        *target = json!({});
    }
    if let Some(object) = target.as_object_mut() {
        object.insert(name.into(), value);
    }
}

/// Moves one entry out of an answer. `answer["name"]` would panic when the answer is no object.
pub fn take(answer: &mut Value, name: &str) -> Value {
    answer.get_mut(name).map(Value::take).unwrap_or_default()
}

/// Whether only the query changed and the data of the last good answer is still there.
pub fn still_there(screen: &Value) -> bool {
    screen["searching"] == true && screen["fault"].is_null()
}

/// The properties of a list that is searched here and not by the app, so that rows beyond the ones
/// on screen are found too.
pub fn searched(screen: &Value, hint: &str, found: usize) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"), "searchBarPlaceholder": hint,
        "pagination": {"hasMore": found > limit(screen), "pageSize": ROWS},
    })
}

/// How many rows a long list shows at the moment.
pub fn limit(screen: &Value) -> usize {
    screen["limit"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS).max(ROWS)
}

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

/// With `searching`, only the query changed: data fetched before may be used again.
async fn fill<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, searching: bool) {
    let mut screen = top(state);
    set(&mut screen, "searching", json!(searching));
    let fault = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    set(&mut screen, "fault", fault);
    put(state, screen);
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query")}))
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

/// Changes a store and hands back what the change returned.
pub async fn change<T: Send + 'static>(ctx: &ExtensionContext, store: &str, work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    sdk::update_store(ctx, store, move |value| {
        let _ = send.send(work(value)?);
        Ok(())
    })
    .await?;
    receive.recv().map_err(|error| error.to_string())
}

/// Remembers one choice, such as a filter, for the next time.
pub async fn remember(ctx: &ExtensionContext, store: &str, name: &'static str, value: Value) -> Result<(), String> {
    change(ctx, store, move |saved| {
        set(saved, name, value);
        Ok(())
    })
    .await
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// Opens another command of the same extension.
pub async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> Result<(), String> {
    let reply = ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": context})).await?;
    ui::checked(reply, "Tezbar could not open the command").map(|_| ())
}

async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app")?;
    Ok(ui::hud("Pasted"))
}

/// Whether every word of the query is in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let hay = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "paste" => paste(ctx, data.as_str().unwrap_or_default()).await,
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"stack": [app.home(payload)]});
            fill(app, ctx, state, false).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            set(&mut screen, "query", json!(ui::clean_line(text(payload, "searchText"), 300)));
            set(&mut screen, "limit", Value::Null);
            put(state, screen);
            fill(app, ctx, state, true).await;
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
    // Every drawing has new action ids. A second press of the same button names an id that is gone
    // by then, so it only draws again and never repeats a payment or a change.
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
            fill(app, ctx, state, false).await;
            draw(app, state)
        }
        After::Changed(title, message) => {
            fill(app, ctx, state, false).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            fill(app, ctx, state, false).await;
            draw(app, state)
        }
        After::Done(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                let result = stack.pop().map(|mut screen| take(&mut screen, "result")).unwrap_or_default();
                // What the form made or changed, for a list that can show it without asking again.
                if let Some(below) = stack.last_mut() {
                    set(below, "patch", result);
                }
            }
            fill(app, ctx, state, false).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

/// Asks before something that moves money, cannot be undone or that others will notice.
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

/// A change that was sent, but nobody knows whether it happened.
pub const UNSURE: &str = "Not Sure It Worked";

/// A change. It is sent once. No answer, or trouble on the way, leaves the result open.
pub async fn write(request: web::Request) -> Result<web::Reply, Fault> {
    let unsure = |why: &str| Fault::titled(UNSURE, format!("{why} The change may still have gone through. Refresh and look before you try again."));
    match request.send().await {
        Ok(reply) if matches!(reply.status, 500 | 502 | 503 | 504) => Err(unsure(&format!("The service answered with HTTP {}.", reply.status))),
        Ok(reply) => Ok(reply),
        Err(error) => Err(unsure(&error)),
    }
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

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// Random bytes as lower-case hexadecimal.
pub fn random_hex(bytes: usize) -> Result<String, String> {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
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

/// "1 row", "2 rows".
pub fn count(number: usize, one: &str) -> String {
    format!("{number} {one}{}", if number == 1 { "" } else { "s" })
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// A character drawn as an icon.
pub fn glyph(sign: &str, tint: &str) -> Value {
    json!({"source": sign, "tintColor": tint})
}

#[derive(Default)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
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

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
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
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Fact>) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 20_000)}), vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), metadata(prefix, facts));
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

/// A field that calls back at every change; its route keeps one id, so no change is lost.
pub fn live(view: &mut View, verb: &str) -> String {
    view.routes.insert(verb.into(), json!({"verb": verb, "data": null}));
    verb.into()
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
    let mut values = payload["formValues"].as_object().cloned().unwrap_or_default();
    values.retain(|name, _| !["secret", "password", "code", "token"].iter().any(|part| name.to_lowercase().contains(part)));
    set(screen, "values", Value::Object(values));
    set(screen, "errors", Value::Null);
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(String, String)]) -> Fault {
    typed(screen, payload);
    let marks: Map<String, Value> = errors.iter().map(|(field, error)| (field.clone(), json!(error))).collect();
    set(screen, "errors", Value::Object(marks));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_ids() {
        assert!(matches("мир А", &["Привет", "Мир a а"]) && !matches("мир нет", &["Мир"]) && matches(" ", &[]));
        assert_eq!([id(&json!(12)), id(&json!("a b")), id(&json!(null))], ["12", "a b", ""]);
        assert_eq!((title_case("MONEY_ADDED"), title_case("ёж-x")), ("Money Added".into(), "Ёж X".into()));
        assert_eq!((count(1, "row"), count(0, "row")), ("1 row".into(), "0 rows".into()));
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
        assert_eq!(random_hex(16).unwrap().len(), 32);
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!(null);
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x", "apiToken": "s3"}}), &[("url".into(), "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
        invalid(&mut screen, &json!({"formValues": null}), &[]);
        assert_eq!(screen["values"], json!({}));
    }
}
