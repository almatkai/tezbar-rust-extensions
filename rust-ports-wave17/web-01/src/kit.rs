//! What the extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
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
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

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

    fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings})
    }
}

/// What to do after an action.
pub enum After {
    Stay,
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String),
    /// Fetch again and show a success message.
    Changed(String),
    Push(Value),
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String),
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
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The user scrolled to the end of a list that said it has more.
    fn more(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        async { Ok(()) }
    }
    /// The app asked for an update. True when the screen has changed.
    fn tick(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<bool, Fault>> + Send {
        async { Ok(false) }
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

fn top(state: &Value) -> Value {
    state["stack"].as_array().and_then(|s| s.last()).filter(|s| s.is_object()).cloned().unwrap_or(json!({}))
}

fn put(state: &mut Value, screen: Value) {
    if let Some(last) = state["stack"].as_array_mut().and_then(|s| s.last_mut()) {
        *last = screen;
    }
}

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

/// The properties of a list that searches by itself.
pub fn searching(query: &str, placeholder: &str) -> Value {
    json!({"__hasServerSearch": true, "filtering": false, "searchText": query, "searchBarPlaceholder": placeholder})
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], searching(text(screen, "query"), ""))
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
    let mut page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if depth > 1 {
        let back = view.callback("back", Value::Null);
        if let Some(props) = page.root["props"].as_object_mut() {
            props.insert("backActionId".into(), json!(back));
        }
    }
    view.finish(state, &page.title, page.root)
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

/// Changes a store and hands back what the change returned.
pub async fn change<T: Send + 'static>(
    ctx: &ExtensionContext,
    store: &str,
    work: impl FnOnce(&mut Value) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    sdk::update_store(ctx, store, move |value| {
        let done = work(value)?;
        send.send(done).map_err(|error| error.to_string())
    })
    .await?;
    receive.recv().map_err(|error| error.to_string())
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the other app").map(|_| ())
}

pub async fn copy(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(|_| ())
}

pub async fn open(ctx: &ExtensionContext, url: &str) -> Result<(), String> {
    ui::open_url(ctx, url).await.map(|_| ())
}

/// Whether every word of the query is in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let hay = texts.join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let words = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => open(ctx, words).await.map(|()| sdk::unchanged()),
        "copy" => copy(ctx, words).await.map(|()| ui::hud("Copied")),
        "paste" => paste(ctx, words).await.map(|()| ui::hud("Pasted")),
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"stack": [app.home(payload)]});
            load(app, ctx, state).await;
        }
        "extension:refresh-session" => {
            let mut screen = top(state);
            if screen["fault"].is_object() {
                return Ok(sdk::unchanged());
            }
            let changed = app.tick(ctx, &mut screen).await?;
            put(state, screen);
            if !changed {
                return Ok(sdk::unchanged());
            }
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::bounded(text(payload, "searchText"), 1000));
            put(state, screen);
            load(app, ctx, state).await;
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

fn stack(state: &mut Value) -> Option<&mut Vec<Value>> {
    state["stack"].as_array_mut()
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state));
    };
    if let Some(done) = common(ctx, &verb, &data).await {
        return done;
    }
    let after = match verb.as_str() {
        "back" => {
            if let Some(stack) = stack(state).filter(|s| s.len() > 1) {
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
                Err(fault) => return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false)),
            }
        }
    };
    Ok(match after {
        After::Stay => sdk::unchanged(),
        After::Redraw => draw(app, state),
        After::Said(title) => with_toast(draw(app, state), &title, "", true),
        After::Reload => {
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Changed(title) => {
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, "", true)
        }
        After::Push(screen) => {
            if let Some(stack) = stack(state) {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Done(title) => {
            if let Some(stack) = stack(state).filter(|s| s.len() > 1) {
                stack.pop();
            }
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, "", true)
        }
    })
}

/// Asks before something that cannot be undone. The command needs a time limit of three minutes.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 300), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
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

/// A good answer, or what went wrong in words. `service` starts the sentences.
pub fn accepted(reply: web::Reply, service: &str) -> Result<web::Reply, Fault> {
    let (title, message) = match reply.status {
        200..=299 => return Ok(reply),
        401 => return Err(Fault::setup("Not Signed In", format!("{service} did not accept the key. Check it in the settings."))),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {}). Try again later.", reply.status)),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Err(Fault::titled(title, message))
}

/// The JSON of a good answer.
pub fn judge(reply: web::Reply, service: &str) -> Result<Value, Fault> {
    accepted(reply, service)?
        .json()
        .map_err(|_| Fault::titled("Unreadable Answer", format!("{service} sent something that is not valid JSON. Try again later.")))
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

/// A key as it can be sent in a header, or a sentence that says what is wrong with it.
pub fn key(preferences: &Value, name: &str, label: &str) -> Result<String, Fault> {
    let value = text(preferences, name).trim();
    if value.is_empty() {
        return Err(Fault::setup(&format!("{label} Needed"), format!("Add your {label} in the extension settings.")));
    }
    if value.len() > 4096 || !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        let message = format!("The {label} contains spaces or characters that cannot be part of it. Paste it again in the extension settings.");
        return Err(Fault::setup(&format!("{label} Not Valid"), message));
    }
    Ok(value.to_owned())
}

/// The address of a server the user set, without a slash at its end.
pub fn server(preferences: &Value, name: &str, default: &str) -> Result<String, Fault> {
    let raw = text(preferences, name).trim().trim_end_matches('/');
    let raw = if raw.is_empty() { default } else { raw };
    match web::safe_link(raw) {
        Some(url) => Ok(url.trim_end_matches('/').to_owned()),
        None => Err(Fault::setup("Address Not Valid", "The server address in the extension settings has to start with https:// or http://.")),
    }
}

/// A finite number, also when the service wrote it as text.
pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite())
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

/// "1 site", "2 sites".
pub fn count(number: usize, thing: &str) -> String {
    format!("{number} {thing}{}", if number == 1 { "" } else { "s" })
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// The icon of a web site, or a globe when the host is not known.
pub fn site_icon(host: &str) -> Value {
    if host.is_empty() {
        return json!("🌐");
    }
    json!({"source": address("https://www.google.com/s2/favicons", &[("sz", "64"), ("domain", host)])})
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
        let title = ui::clean_line(self.title, 600);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &ui::clean_line(self.subtitle, 600), None, self.actions);
        let shown = |a: &Value| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty());
        let accessories: Vec<Value> = self.accessories.into_iter().filter(shown).collect();
        item["props"]["accessories"] = Value::Array(accessories);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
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
    Label(String, String),
    Tags(&'static str, Vec<(String, &'static str)>),
    Link(String, String, String),
    Line,
}

impl Fact {
    pub fn label(title: &str, value: impl Into<String>) -> Self {
        Self::Label(title.into(), value.into())
    }

    pub fn link(title: &str, text: &str, url: impl Into<String>) -> Self {
        Self::Link(title.into(), text.into(), url.into())
    }
}

/// Empty values are left out, and so are lines with nothing on one of their sides.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let mut nodes = vec![];
    let mut line = false;
    for fact in facts {
        let node = match fact {
            Fact::Label(title, value) if !value.trim().is_empty() => {
                ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![])
            }
            Fact::Tags(title, tags) if !tags.is_empty() => {
                let item = format!("{prefix}.TagList.Item");
                let tags = tags.into_iter().map(|(text, color)| ui::node(&item, json!({"text": ui::clean_line(&text, 200), "color": color}), vec![]));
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

/// An action that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

/// The shortcut of the action added last.
pub fn shortcut(view: &mut View, key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": ["cmd"], "key": key});
    }
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    shortcut(view, "r");
    id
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
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work was interrupted".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_numbers() {
        assert!(matches("мир А", &["Привет", "Мир a а"]) && !matches("мир нет", &["Мир"]) && matches(" ", &[]));
        assert_eq!([0.0, 999.4, -1234.0, 1234567.0].map(grouped), ["0", "999", "-1,234", "1,234,567"]);
        assert_eq!((number(&json!("1.5")), number(&json!("NaN")), number(&json!(null))), (Some(1.5), None, None));
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
            assert_eq!(fault.settings, status == 401);
        }
    }

    #[test]
    fn settings_are_checked() {
        let of = |value: &str| json!({"k": value});
        assert_eq!(key(&of(" ab-1 "), "k", "API Key"), Ok("ab-1".into()));
        for bad in ["", "  ", "two words", "ключ"] {
            let fault = key(&of(bad), "k", "API Key").unwrap_err();
            assert!(fault.settings && (bad.trim().is_empty() || !fault.message.contains(bad)), "{fault:?}");
        }
        assert_eq!(server(&of("https://a.example/x/"), "k", "https://d.example"), Ok("https://a.example/x".into()));
        assert_eq!(server(&json!({}), "k", "https://d.example"), Ok("https://d.example".into()));
        assert!(server(&of("ftp://a"), "k", "https://d.example").is_err());
    }

    #[test]
    fn a_failed_form_keeps_its_input() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }
}
