//! What the extensions share: a stack of screens, forms, questions, rows and answers of services.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
//! A screen with `live` set is loaded again at the interval of the command.
use serde_json::{json, Value};
use std::{future::Future, path::PathBuf};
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
    /// Where to read more: label and address.
    pub link: Option<(String, String)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { title: "Something Went Wrong".into(), message, settings: false, link: None }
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
    /// Redraw with a success message.
    Said(String, String),
    /// Load again and show a success message.
    Changed(String, String),
    Push(Value),
    /// Leave this screen, load the one below and show a success message there.
    Done(String, String),
    /// Go back to the first screen, load it and show a success message.
    Home(String, String),
    /// Leave this screen and write these values into the one below, a form that asked for them.
    Give(Value),
}

/// Why a screen is loaded.
#[derive(Clone, Copy, PartialEq)]
pub enum Why {
    /// It was opened, refreshed or changed.
    Asked,
    /// Its time came again, or a background task has news.
    Again,
    /// Only the query changed: data fetched before may be used again.
    Search,
    /// The user reached the end; `screen["pages"]` has grown.
    More,
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value, why: Why) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value);
    /// More actions for the page that says why nothing could be loaded.
    fn ways_out(&self, _screen: &Value, _view: &mut View) -> Vec<String> {
        vec![]
    }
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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, why: Why) {
    let mut screen = top(state);
    screen["fault"] = match app.load(ctx, &mut screen, why).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page<A: App>(app: &A, screen: &Value, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    let mut ids = vec![refresh(view)];
    ids.extend(app.ways_out(screen, view));
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({"__hasServerSearch": true, "filtering": false, "searchText": text(screen, "query"), "actionIds": ids}))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(message));
        detail(&markdown, vec![], ids)
    };
    (title.to_owned(), root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let mut view = View::default();
    let (title, mut root) = if screen["fault"].is_object() { fault_page(app, &screen, &mut view) } else { app.draw(&screen, &mut view) };
    if state["stack"].as_array().is_some_and(|stack| stack.len() > 1) {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &title, root)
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

/// A repeated load. Nothing is drawn when nothing changed. A click that was on its way to the
/// previous drawing still finds its action: `reply::settle` keeps those.
async fn poll<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) -> Value {
    let before = top(state);
    if before["live"] != true {
        return sdk::unchanged();
    }
    load(app, ctx, state, Why::Again).await;
    if top(state) == before {
        return sdk::unchanged();
    }
    draw(app, state)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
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
            load(app, ctx, state, Why::Asked).await;
        }
        "extension:refresh-session" => return Ok(poll(app, ctx, state).await),
        "extension:load-more" => {
            let mut screen = top(state);
            screen["pages"] = json!(screen["pages"].as_u64().unwrap_or(1) + 1);
            put(state, screen);
            load(app, ctx, state, Why::More).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["pages"] = json!(1);
            put(state, screen);
            load(app, ctx, state, Why::Search).await;
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

/// Objects are merged, everything else is replaced.
fn merge(into: &mut Value, from: Value) {
    match (into, from) {
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                merge(into.entry(key).or_insert(Value::Null), value);
            }
        }
        (into, from) => *into = from,
    }
}

fn pop(state: &mut Value, all: bool) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        let keep = if all { 1 } else { stack.len() - 1 };
        stack.truncate(keep);
    }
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
            pop(state, false);
            // Something below was changed from a screen above it, or changes all the time.
            if state["stale"].take() == true || top(state)["live"] == true { After::Reload } else { After::Redraw }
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
    if matches!(after, After::Done(..) | After::Home(..)) {
        pop(state, matches!(after, After::Home(..)));
    }
    let said = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => None,
        After::Said(title, message) => Some((title, message)),
        After::Give(values) => {
            pop(state, false);
            let mut screen = top(state);
            merge(&mut screen, values);
            put(state, screen);
            None
        }
        After::Reload => {
            load(app, ctx, state, Why::Asked).await;
            None
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state, Why::Asked).await;
            None
        }
        After::Changed(title, message) | After::Done(title, message) | After::Home(title, message) => {
            load(app, ctx, state, Why::Asked).await;
            state["stale"] = json!(state["stack"].as_array().is_some_and(|stack| stack.len() > 1));
            Some((title, message))
        }
    };
    let reply = draw(app, state);
    Ok(match said {
        Some((title, message)) => with_toast(reply, &title, &message, true),
        None => reply,
    })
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

/// Hides the window of Tezbar after something was started elsewhere.
pub async fn hide(ctx: &ExtensionContext) {
    // What the user wanted has happened; a window that stays open is no failure.
    let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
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

/// A change is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request) -> Result<web::Reply, String> {
    request.send().await.map_err(|error| if error.contains("too long") || error.contains("dropped") { format!("{error}. The change may still have gone through; look before trying again.") } else { error })
}

/// What went wrong in words, for a status that is no success. `service` starts the sentences.
pub fn refusal(status: u16, service: &str) -> Fault {
    let (title, message) = match status {
        401 => ("Not Signed In", format!("{service} did not accept the key.")),
        403 => ("No Access", format!("{service} refused this request (HTTP 403).")),
        404 => ("Not Found", format!("{service} does not know this (HTTP 404).")),
        429 => ("Too Many Requests", format!("{service} limits how often it can be asked. Wait a minute, then try again.")),
        500..=599 => ("Service Trouble", format!("{service} has problems at the moment (HTTP {status}). Try again later.")),
        status => ("Request Refused", format!("{service} answered with HTTP {status}.")),
    };
    Fault::titled(title, message)
}

/// The JSON of a good answer, `null` for an empty one, or what went wrong in words.
pub fn judge(reply: &web::Reply, service: &str) -> Result<Value, Fault> {
    if !reply.ok() {
        return Err(refusal(reply.status, service));
    }
    if reply.body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    reply.json().map_err(|_| Fault::titled("Unreadable Answer", format!("{service} sent something that is not valid JSON. Try again later.")))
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

/// A text of a service, short enough for one line.
pub fn line(value: &Value, key: &str) -> String {
    ui::clean_line(text(value, key), 300)
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// The app draws only some of the built-in icons. The others are characters here.
pub fn icon(name: &str, tint: &str) -> Value {
    let glyph = match name {
        "camera" => "◉",
        "check-circle" => "✓",
        "circle-filled" => "●",
        "layers" => "❏",
        "light-bulb" => "☼",
        "music" => "♫",
        "pause" => "‖",
        "play" => "▶",
        "shield" => "⛨",
        "video" => "▶",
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
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 300);
        let mut item = ui::list_item(self.id, if title.is_empty() { "Untitled" } else { &title }, &ui::clean_line(self.subtitle, 300), None, self.actions);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let shown: Vec<Value> = self.accessories.into_iter().filter(|a| a["icon"].is_object() || a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty())).collect();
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

/// A picture or a colour with a name. `content` is `{"source": ..}` or `{"color": ..}`.
pub fn tile(id: &str, title: &str, subtitle: &str, content: Value, actions: Vec<String>) -> Value {
    ui::node("Grid.Item", json!({"id": id, "title": ui::clean_line(title, 200), "subtitle": ui::clean_line(subtitle, 200), "content": content, "actionIds": actions}), vec![])
}

/// One line of the panel beside a list item or a text.
pub enum Fact<'a> {
    Label(&'a str, String),
    Line,
}

/// Empty values are left out.
fn metadata(prefix: &str, facts: Vec<Fact>) -> Option<Value> {
    let (mut nodes, mut gap) = (vec![], false);
    for fact in facts {
        match fact {
            Fact::Line => gap = !nodes.is_empty(),
            Fact::Label(title, value) if !value.trim().is_empty() => {
                if std::mem::take(&mut gap) {
                    nodes.push(ui::node(&format!("{prefix}.Separator"), json!({}), vec![]));
                }
                nodes.push(ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(&value, 1000)}), vec![]));
            }
            Fact::Label(..) => {}
        }
    }
    (!nodes.is_empty()).then(|| ui::node(prefix, json!({}), nodes))
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: Vec<Fact>) {
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 12_000)}), vec![]);
    if let Some(metadata) = metadata("List.Item.Detail.Metadata", facts) {
        panel["metadata"] = metadata;
    }
    item["children"] = json!([panel]);
}

/// A page of text.
pub fn detail(markdown: &str, facts: Vec<Fact>, actions: Vec<String>) -> Value {
    let mut page = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if let Some(metadata) = metadata("Detail.Metadata", facts) {
        page["metadata"] = metadata;
    }
    page
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

/// Gives the last added action a shortcut.
pub fn key(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    key(view, &["cmd"], "r");
    id
}

pub fn copy(view: &mut View, title: &str, text: &str, said: &str) -> String {
    view.action(title, "copy", json!({"text": text, "said": said}))
}

/// A form field. What was typed before a failed attempt and its error come back from `screen`.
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

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect::<serde_json::Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

/// A moment of a service: ISO 8601, with or without a time zone.
pub fn moment(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let zoned = chrono::DateTime::parse_from_rfc3339(raw).ok().map(|date| date.to_utc());
    let plain = || chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|date| date.and_utc());
    let day = || chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?.and_hms_opt(12, 0, 0).map(|date| date.and_utc());
    zoned.or_else(plain).or_else(day)
}

/// The user's home folder. Test builds use only the folder the test names.
#[cfg(not(feature = "fixture-network"))]
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(feature = "fixture-network")]
pub fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).filter(|home| home.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_sentences() {
        let reply = |status, body: &str| web::Reply { status, headers: Default::default(), body: body.into() };
        assert_eq!(judge(&reply(200, "{\"a\":1}"), "It").unwrap()["a"], 1);
        assert_eq!(judge(&reply(204, " "), "It"), Ok(Value::Null));
        for status in [200, 302, 401, 403, 404, 418, 429, 503] {
            let fault = judge(&reply(status, "<html>key=1</html>"), "The API").unwrap_err();
            assert!(fault.message.starts_with("The API") && !fault.message.contains("html"), "{fault:?}");
        }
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
    fn moments_of_every_shape_are_read() {
        assert_eq!(moment("2026-01-02T03:04:05Z"), moment("2026-01-02T03:04:05"));
        assert_eq!(moment("2026-01-02").unwrap().to_rfc3339(), "2026-01-02T12:00:00+00:00");
        assert!(moment("").is_none() && moment("99999999-01-01").is_none() && moment("завтра").is_none());
    }

    #[test]
    fn icons_the_app_cannot_draw_are_characters() {
        assert_eq!(icon("light-bulb", "blue")["source"], "☼");
        assert_eq!(icon("folder", "red"), json!({"source": "raycast-folder", "tintColor": "red"}));
    }
}
