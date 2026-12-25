//! What the extensions share: a stack of screens, forms, confirmations and rows. Copied from the
//! accepted `data-01` lane and cut down; new are `Setup`, grids and the notes about hidden rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use serde_json::{json, Value};
use std::{future::Future, path::PathBuf, time::{Duration, Instant}};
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

/// The command and the settings it was opened with.
pub struct Setup {
    pub command: String,
    pub preferences: Value,
}

impl Setup {
    /// Only the opening call brings the settings, so the session keeps them.
    pub fn new(command: &str, op: &str, payload: &Value, state: &mut Value) -> Self {
        if op == "extension:run-command" {
            state["preferences"] = payload["preferences"].clone();
        }
        Self { command: command.into(), preferences: state["preferences"].clone() }
    }

    pub fn text(&self, key: &str) -> &str {
        text(&self.preferences, key).trim()
    }

    pub fn flag(&self, key: &str) -> bool {
        self.preferences[key] == true
    }

    /// A file or folder from the settings, which may be written with `~`.
    pub fn path(&self, key: &str) -> Option<PathBuf> {
        let value = &self.preferences[key];
        absolute(value.as_str().or(value["path"].as_str()).or(value[0].as_str()).unwrap_or_default())
    }
}

pub fn absolute(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    let path = match raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
        Some(rest) => dirs::home_dir()?.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(raw),
    };
    (path.is_absolute() && !raw.contains('\0')).then_some(path)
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
    /// Leave this screen, put these fields into the one below and show a success message there.
    Give(Value, String, String),
}

pub fn said(title: &str, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Said(title.into(), message.into()))
}

pub struct Page {
    pub title: String,
    pub root: Value,
    /// The extension changes this page by itself and asks for a new drawing when it does.
    pub live: bool,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root, live: false }
    }
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows. `screen["searching"]` is true when only the query changed.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The user scrolled to the end of a list that said it has more.
    fn more(&self, _ctx: &ExtensionContext, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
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
    screen["searching"] = json!(searching);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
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
        let kind = if screen["grid"] == true { "Grid" } else { "List" };
        ui::node(kind, searchable(screen, json!({})), vec![ui::empty(&format!("{kind}.EmptyView"), title, message, &ids)])
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

/// The properties of a list or grid that filters by itself.
pub fn searchable(screen: &Value, mut props: Value) -> Value {
    props["__hasServerSearch"] = json!(true);
    props["filtering"] = json!(false);
    props["searchText"] = json!(text(screen, "query"));
    props
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page: Page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    state["live"] = json!(page.live);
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

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// A host call that has to succeed.
pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value, failed: &str) -> Result<Value, Fault> {
    Ok(ui::checked(ctx.host(method, params).await?, failed)?)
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

/// Work on the disk, away from the task that answers the app.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "Reading or writing files was interrupted".into())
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
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            state["stack"] = json!([app.home(payload)]);
            fill(app, ctx, state, false).await;
        }
        "extension:refresh-session" if state["live"] != true => return Ok(sdk::unchanged()),
        "extension:refresh-session" => {
            fill(app, ctx, state, false).await;
            // What happened by itself since the last drawing: title and message.
            let mut screen = top(state);
            let news = screen["news"].take();
            put(state, screen);
            if let (Some(title), Some(message)) = (news[0].as_str(), news[1].as_str()) {
                return Ok(with_toast(draw(app, state), title, message, true));
            }
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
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
                Err(fault) => return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false)),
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
                stack.pop();
            }
            fill(app, ctx, state, false).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Give(fields, title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            let mut screen = top(state);
            for (name, value) in fields.as_object().into_iter().flatten() {
                screen[name] = value.clone();
            }
            put(state, screen);
            fill(app, ctx, state, false).await;
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

/// Asks before something that cannot be undone or that others will notice.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let params = json!({
        "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", params).await?;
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

/// What went wrong, in words, or nothing for a good answer. `service` starts the sentences.
pub fn refusal(status: u16, service: &str) -> Option<Fault> {
    let (title, message) = match status {
        200..=299 => return None,
        401 => ("Not Signed In", format!("{service} did not accept the key.")),
        402 => ("Payment Needed", format!("{service} asks for payment. Look at the credit of your account there.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {status}). Try again later.")),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Some(Fault::titled(title, message))
}

/// The JSON of a good answer, or what went wrong in words.
pub fn judge(reply: web::Reply, service: &str) -> Result<Value, Fault> {
    if let Some(fault) = refusal(reply.status, service) {
        return Err(fault);
    }
    reply.json().map_err(|_| Fault::titled("Unreadable Answer", format!("{service} sent something that is not valid JSON. Try again later.")))
}

/// `base` with a query made of `pairs`.
pub fn address(base: &str, pairs: &[(&str, &str)]) -> String {
    let query: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", sdk::encode_component(value))).collect();
    format!("{base}?{}", query.join("&"))
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn strings(value: &Value) -> Vec<String> {
    array(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// The paths chosen in a file field, which hands over one path or a list of them.
pub fn chosen(value: &Value) -> Vec<String> {
    match value.as_str().map(str::trim) {
        Some("") => vec![],
        Some(one) => vec![one.to_owned()],
        None => strings(value),
    }
}

pub fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

/// The app draws only some of the built-in icons, and reads only the part of a name after its last
/// dash. The others are characters here.
pub fn icon(name: &str, tint: &str) -> Value {
    let glyph = match name {
        "dot" => "●",
        "envelope" => "✉",
        "image" => "▧",
        "pencil" => "✎",
        "book" => "▯",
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
        let shown: Vec<Value> = self.accessories.into_iter().filter(|a| a["text"].as_str().is_some_and(|s| !s.is_empty())).collect();
        item["props"]["accessories"] = Value::Array(shown);
        item
    }
}

/// A heading that says how many of the rows are shown when some are left out.
pub fn heading(title: &str, shown: usize, all: usize) -> String {
    if shown < all { format!("{title} ({shown} of {all}, type to narrow down)") } else { title.to_owned() }
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// One line of the panel beside a Detail or a list item.
pub enum Fact {
    Label(&'static str, String),
    Tags(&'static str, Vec<String>),
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Vec<Value> {
    let mut nodes = vec![];
    for fact in facts {
        nodes.push(match fact {
            Fact::Label(title, value) if !value.trim().is_empty() => ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]),
            Fact::Tags(title, tags) if !tags.is_empty() => {
                let tags = tags.into_iter().map(|tag| ui::node(&format!("{prefix}.TagList.Item"), json!({"text": ui::clean_line(&tag, 200)}), vec![]));
                ui::node(&format!("{prefix}.TagList"), json!({"title": title}), tags.collect())
            }
            _ => continue,
        });
    }
    nodes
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
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 20_000)}), vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), metadata(prefix, facts));
    item["children"] = json!([panel]);
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": ["cmd"], "key": "r"});
    }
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
            children = array(value).iter().map(|o| ui::node(&item, json!({"value": o[0], "title": o[1]}), vec![])).collect();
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
        values.retain(|name, _| !name.to_lowercase().contains("password"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_the_app_cannot_draw_are_characters() {
        assert_eq!(icon("envelope", "blue"), json!({"source": "✉", "tintColor": "blue"}));
        assert_eq!(icon("folder", "red"), json!({"source": "raycast-folder", "tintColor": "red"}));
    }

    #[test]
    fn words_and_paths() {
        assert!(matches("мир А", &["Привет", "Мир a а"]) && !matches("мир нет", &["Мир"]) && matches(" ", &[]));
        assert_eq!(String::from(Fault::titled("A", "b")), "A: b");
        assert!(absolute("relative/x").is_none() && absolute("").is_none() && absolute("~x").is_none());
        assert_eq!(chosen(&json!(["a", 1, "b"])), ["a", "b"]);
        assert_eq!((chosen(&json!("a")).len(), chosen(&json!("")).len(), chosen(&Value::Null).len()), (1, 0, 0));
        assert_eq!((plural(1, "file"), plural(0, "file")), ("1 file".into(), "0 files".into()));
    }

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        for status in [200, 302, 401, 402, 403, 404, 418, 429, 503] {
            let fault = judge(reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
        assert_eq!(address("https://a.example/x", &[("q", "Мост & co")]), "https://a.example/x?q=%D0%9C%D0%BE%D1%81%D1%82%20%26%20co");
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x", "smtpPassword": "s3"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }
}
