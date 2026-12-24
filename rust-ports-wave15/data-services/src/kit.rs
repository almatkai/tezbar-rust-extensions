//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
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
    /// Leave this screen, refresh the one below and show a success message there.
    Done(String, String),
    Reply(Value),
}

pub struct Page {
    pub title: String,
    pub root: Value,
    pub poll: Option<u64>,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root, poll: None }
    }
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    screen["appending"] = json!(false);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page(app_page: &Value, view: &mut View) -> Page {
    let fault = &app_page["fault"];
    let mut ids = vec![view.action("Try Again", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if app_page["server"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], json!({"__hasServerSearch": true, "filtering": false}))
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
    let mut reply = view.finish(state, &page.title, page.root);
    reply["refreshMs"] = json!(page.poll);
    state["polls"] = json!(page.poll.is_some());
    reply
}

fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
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
            load(app, ctx, state).await;
        }
        // The app asks at one fixed interval for every screen of the command.
        "extension:refresh-session" if state["polls"] != true => return Ok(sdk::unchanged()),
        "extension:refresh-session" => load(app, ctx, state).await,
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            put(state, screen);
            load(app, ctx, state).await;
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["more"].is_null() || screen["more"] == false {
                return Ok(sdk::unchanged());
            }
            screen["appending"] = json!(true);
            if let Err(fault) = app.load(ctx, &mut screen).await {
                return Ok(ui::toast("Could Not Load More", &fault.message, false));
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
        // A dropdown: remember the choice, then redraw, or reload if the server filters.
        "set" | "set-load" => {
            let mut screen = top(state);
            screen[text(&data, "key")] = payload["formValues"]["value"].clone();
            put(state, screen);
            if verb == "set" { After::Redraw } else { After::Reload }
        }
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
        After::Reply(reply) => reply,
        After::Redraw => draw(app, state),
        After::Said(title, message) => with_toast(draw(app, state), &title, &message, true),
        After::Reload => {
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Changed(title, message) => {
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state).await;
            draw(app, state)
        }
        After::Done(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            load(app, ctx, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
    })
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

/// A read. Rate limits and server trouble are waited out twice; use it for reads only.
pub async fn read(request: impl Fn() -> web::Request) -> Result<web::Reply, String> {
    let mut wait = if cfg!(feature = "fixture-network") { 20 } else { 500 };
    for _ in 0..2 {
        let reply = request().send().await?;
        if !matches!(reply.status, 429 | 502 | 503 | 504) {
            return Ok(reply);
        }
        let asked = reply.header("retry-after").and_then(|s| s.trim().parse::<u64>().ok());
        if asked.is_some_and(|seconds| seconds > 5) {
            return Ok(reply);
        }
        tokio::time::sleep(Duration::from_millis(asked.map_or(wait, |s| (s * 1000).max(wait)))).await;
        wait *= 3;
    }
    request().send().await
}

/// Reads JSON. A refused key points to the settings.
pub async fn fetch(request: impl Fn() -> web::Request) -> Result<Value, Fault> {
    let reply = read(request).await?;
    if reply.status == 401 {
        return Err(Fault::setup("Access Was Refused", "The service did not accept your key (HTTP 401). Check it in the extension settings.", None));
    }
    Ok(reply.success()?.json()?)
}

/// A change. It is sent once. Without an answer nobody knows whether it happened.
pub async fn write(request: web::Request) -> Result<web::Reply, String> {
    request.send().await.map_err(|error| {
        format!("{error} The change may still have gone through; refresh and look before trying again.")
    })
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Appends the next page, or replaces what was there.
pub fn collect(screen: &mut Value, rows: Vec<Value>) {
    if screen["appending"] == true {
        if let Some(old) = screen["rows"].as_array_mut() {
            old.extend(rows);
            return;
        }
    }
    screen["rows"] = Value::Array(rows);
}

/// Any JSON scalar as text.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 1000),
        Value::Bool(true) => "Yes".into(),
        Value::Bool(false) => "No".into(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// An id that may be a number or a string.
pub fn id(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 300),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn when(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw).ok().map(|t| t.with_timezone(&Utc))
}

pub fn stamp(raw: &str) -> String {
    when(raw).map_or_else(String::new, |t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string())
}

pub fn size(bytes: f64) -> String {
    let mut value = if bytes.is_finite() { bytes.max(0.0) } else { 0.0 };
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if value < 1024.0 {
            return if unit == "B" { format!("{value:.0} B") } else { format!("{value:.1} {unit}") };
        }
        value /= 1024.0;
    }
    format!("{value:.1} PB")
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
        "at-symbol" => "＠",
        "building" => "▥",
        "check-circle" => "✓",
        "circle-filled" => "●",
        "hard-drive" => "▤",
        "hourglass" => "⌛",
        "info-01" => "ⓘ",
        "layers" => "≡",
        "play" => "▶",
        "plug" => "⚡",
        "question-mark" => "？",
        "speech-bubble" => "❝",
        "switch" => "⇄",
        _ => return json!({"source": format!("raycast-{name}"), "tintColor": tint}),
    };
    json!({"source": glyph, "tintColor": tint})
}

pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub accessories: Vec<Value>,
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self { id: "", title: "", subtitle: "", icon: Value::Null, accessories: vec![], keywords: vec![], actions: vec![] }
    }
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

fn labels(prefix: &str, rows: &[(&str, String)]) -> Vec<Value> {
    rows.iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| {
            let value = ui::clean_line(value, 1000);
            ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": value}), vec![])
        })
        .collect()
}

/// A Detail with label rows at its side. Empty values are left out.
pub fn detail(markdown: &str, rows: &[(&str, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    if rows.iter().any(|(_, v)| !v.is_empty()) {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), labels("Detail.Metadata", rows));
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: &[(&str, String)]) {
    let prefix = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    panel["metadata"] = ui::node(prefix, json!({}), labels(prefix, rows));
    item["children"] = json!([panel]);
}

/// Text that is shown exactly as it is, such as a log or a configuration file.
pub fn code(raw: &str, max: usize) -> String {
    let clean = ui::bounded(raw, max);
    let longest = clean.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let cut = if clean.len() < raw.len() && raw.len() > max { "\n\nOnly the first part is shown." } else { "" };
    format!("{fence}\n{clean}\n{fence}{cut}")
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

/// A dropdown whose choice is kept in `screen[key]`.
pub fn choice(view: &mut View, tooltip: &str, key: &str, selected: &str, reload: bool, options: &[(&str, &str)]) -> Value {
    let mut node = view.dropdown(tooltip, selected, "", options.iter().copied());
    let id = view.callback(if reload { "set-load" } else { "set" }, json!({"key": key}));
    node["props"]["actionId"] = json!(id);
    node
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

/// Form fields whose value must never go back into a view.
fn sensitive(name: &str) -> bool {
    let name = name.to_lowercase();
    ["secret", "password", "token", "key"].iter().any(|word| name.contains(word))
}

/// Keeps what was typed, except secrets, for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !sensitive(name));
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
    fn icons_the_app_cannot_draw_are_characters() {
        assert_eq!(icon("check-circle", "blue"), json!({"source": "✓", "tintColor": "blue"}));
        assert_eq!(icon("folder", "red"), json!({"source": "raycast-folder", "tintColor": "red"}));
    }

    #[test]
    fn code_cannot_escape_its_fence() {
        let shown = code("a\n````\n# not a heading", 1000);
        assert!(shown.starts_with("`````\n") && shown.ends_with("\n`````"), "{shown}");
        assert!(code("аб\u{1F600}в", 5).contains("аб\n"));
        assert!(code("", 5).starts_with("```"));
    }

    #[test]
    fn sizes_and_names_read_well() {
        assert_eq!(size(0.0), "0 B");
        assert_eq!(size(1536.0), "1.5 KB");
        assert_eq!(size(f64::NAN), "0 B");
        assert_eq!(size(1e30), format!("{:.1} PB", 1e30 / 1024f64.powi(5)));
        assert_eq!(title_case("changes_requested"), "Changes Requested");
        assert_eq!(title_case("ожидание"), "Ожидание");
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x", "tokenSecret": "s3"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3"));
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn pages_are_appended_only_when_asked() {
        let mut screen = json!({"rows": [1], "appending": true});
        collect(&mut screen, vec![json!(2)]);
        assert_eq!(screen["rows"], json!([1, 2]));
        screen["appending"] = json!(false);
        collect(&mut screen, vec![json!(3)]);
        assert_eq!(screen["rows"], json!([3]));
    }
}