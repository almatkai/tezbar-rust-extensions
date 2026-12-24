//! What the extensions share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back, searching or changing a filter costs no request.
//! Lists search and page their own rows: the app filters only the rows it was given.
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::future::Future;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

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
    /// Whether the search text of this screen goes to a service.
    fn searches(&self, _screen: &Value) -> bool {
        false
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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value) {
    let mut screen = top(state);
    screen["appending"] = json!(false);
    screen["fault"] = match app.load(ctx, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    put(state, screen);
}

fn fault_page(app_page: &Value, searches: bool, view: &mut View) -> Page {
    let fault = &app_page["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    // The search text goes on reaching the service, so that a refused search can be corrected.
    let props = if searches {
        json!({"__hasServerSearch": true, "filtering": false, "searchText": text(app_page, "query")})
    } else {
        json!({})
    };
    let root = list(vec![ui::empty("List.EmptyView", title, message, &ids)], props);
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page: Page = if screen["fault"].is_object() {
        fault_page(&screen, app.searches(&screen), &mut view)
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
        "extension:refresh-session" => {
            // What is on screen is better than an error nobody asked for.
            let before = state.clone();
            let mut screen = top(state);
            screen["auto"] = json!(true);
            put(state, screen);
            load(app, ctx, state).await;
            let mut screen = top(state);
            if let Some(screen) = screen.as_object_mut() {
                screen.remove("auto");
            }
            let same = screen == top(&before);
            if same || screen["fault"].is_object() {
                *state = before;
                return Ok(sdk::unchanged());
            }
            put(state, screen);
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["pages"] = json!(0);
            let fetch = app.searches(&screen);
            put(state, screen);
            if fetch {
                // The app cancels this call when more is typed.
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                load(app, ctx, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            screen["pages"] = json!(screen["pages"].as_u64().unwrap_or(0).saturating_add(1));
            if screen["more"] == true {
                screen["appending"] = json!(true);
                if let Err(fault) = app.load(ctx, &mut screen).await {
                    return Ok(ui::toast("Could Not Load More", &fault.message, false));
                }
                screen["appending"] = json!(false);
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

/// `in_progress` as "In progress".
pub fn words(raw: &str) -> String {
    let line = ui::clean_line(&raw.replace(['_', '-'], " "), 300);
    let mut chars = line.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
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

/// "5 minutes ago". Times ahead of this computer's clock count as now.
pub fn since(raw: &str, now: DateTime<Utc>) -> String {
    let Some(at) = when(raw) else { return "unknown time".into() };
    let seconds = (now - at).num_seconds().max(0);
    let units = [("year", 31_536_000), ("month", 2_592_000), ("day", 86_400), ("hour", 3_600), ("minute", 60)];
    match units.iter().find(|(_, size)| seconds >= *size) {
        Some((unit, size)) => {
            let count = seconds / size;
            format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
        }
        None => "just now".into(),
    }
}

/// A Unix time in seconds, as the clock on the wall shows it.
pub fn moment(seconds: f64) -> String {
    let whole = if seconds > 0.0 && seconds < 1e11 { seconds as i64 } else { return String::new() };
    DateTime::from_timestamp(whole, 0).map_or_else(String::new, |t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string())
}

/// Keeps a choice for the next time the command is opened.
pub async fn remember(ctx: &ExtensionContext, name: &'static str, value: &Value) {
    let value = value.clone();
    // Not worth an error: the choice still holds in this session.
    let _ = sdk::update_store(ctx, "choices", move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        store[name] = value;
        Ok(())
    })
    .await;
}

pub async fn remembered(ctx: &ExtensionContext, name: &str) -> String {
    sdk::read_store(ctx, "choices").await.map(|store| text(&store, name).to_owned()).unwrap_or_default()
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
    let glyph = match name.trim_end_matches("-16") {
        "app-window" => "▭",
        "app-window-list" | "text" => "☰",
        "bank-note" | "coins" => "¤",
        "bell" => "🔔",
        "box" => "▣",
        "building" => "▥",
        "check-circle" => "✓",
        "circle-filled" | "dot" => "●",
        "cog" => "⚙",
        "globe-01" => "◎",
        "hard-drive" => "▤",
        "key" => "⚿",
        "layers" => "≡",
        "plug" => "⚡",
        "power" => "◉",
        "two-people" => "♙",
        "x-mark-circle" => "×",
        name => return json!({"source": format!("raycast-{name}"), "tintColor": tint}),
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

/// The rows of a list that match the search text, as many as have been scrolled to.
pub struct Window<'a> {
    pub rows: Vec<&'a Value>,
    pub total: usize,
    more: bool,
    query: String,
}

pub fn window<'a>(screen: &'a Value, rows: impl IntoIterator<Item = &'a Value>, words: impl Fn(&Value) -> String) -> Window<'a> {
    let query = text(screen, "query").to_owned();
    let wanted: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let mut found: Vec<&Value> = rows
        .into_iter()
        .filter(|row| {
            wanted.is_empty() || {
                let words = words(row).to_lowercase();
                wanted.iter().all(|w| words.contains(w))
            }
        })
        .collect();
    let limit = usize::try_from(screen["pages"].as_u64().unwrap_or(0)).unwrap_or(0).saturating_add(1).saturating_mul(ROWS);
    let total = found.len();
    found.truncate(limit);
    Window { rows: found, total, more: total > limit || screen["more"] == true, query }
}

impl Window<'_> {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// A List that leaves searching and paging to this extension.
    pub fn list(&self, placeholder: &str, children: Vec<Value>, extra: Value) -> Value {
        let mut root = list(children, json!({
            "__hasServerSearch": true, "filtering": false, "searchText": self.query,
            "searchBarPlaceholder": placeholder, "pagination": {"hasMore": self.more},
        }));
        for (name, value) in extra.as_object().into_iter().flatten() {
            root["props"][name] = value.clone();
        }
        root
    }

    /// What to say when no row is left: nothing there at all, or nothing that matches.
    pub fn nothing(&self, title: &str, message: &str, actions: &[String]) -> Value {
        if self.query.is_empty() {
            ui::empty("List.EmptyView", title, message, actions)
        } else {
            ui::empty("List.EmptyView", "No Matches", "Nothing here matches the search text.", actions)
        }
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

/// Rows under a heading that counts them.
pub fn section(title: &str, count: usize, rows: Vec<Value>) -> Value {
    let mut section = ui::section(title, rows);
    section["props"]["subtitle"] = json!(count.to_string());
    section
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

/// A dropdown. `set` and `set-load` keep the choice in `screen[key]`; the extension handles other verbs.
pub fn choice(view: &mut View, tooltip: &str, key: &str, selected: &str, verb: &str, options: &[(&str, &str)]) -> Value {
    let mut node = view.dropdown(tooltip, selected, "", options.iter().copied());
    let id = view.callback(verb, json!({"key": key}));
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

/// Whether a field of this name holds something that must not be shown or kept.
pub fn is_secret(name: &str) -> bool {
    let name: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    ["secret", "password", "passwd", "token", "accesskey", "apikey", "privatekey"].iter().any(|s| name.contains(s))
}

/// Keeps what was typed, except secrets, for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !is_secret(name));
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
        assert_eq!(icon("check-circle-16", "green"), json!({"source": "✓", "tintColor": "green"}));
        assert_eq!(icon("warning-16", "red"), json!({"source": "raycast-warning", "tintColor": "red"}));
    }

    #[test]
    fn a_failed_search_can_be_corrected() {
        let screen = json!({"query": "s3", "fault": {"title": "No Answer", "message": "Try later"}});
        let page = fault_page(&screen, true, &mut View::default());
        assert_eq!(page.root["props"], json!({"__hasServerSearch": true, "filtering": false, "searchText": "s3"}));
        assert_eq!(fault_page(&screen, false, &mut View::default()).root["props"], json!({}));
    }

    #[test]
    fn code_cannot_escape_its_fence() {
        let shown = code("a\n````\n# not a heading", 1000);
        assert!(shown.starts_with("`````\n") && shown.ends_with("\n`````"), "{shown}");
        assert!(code("аб\u{1F600}в", 5).contains("аб\n"));
        assert!(code("", 5).starts_with("```"));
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
    fn searching_looks_at_every_row_and_pages_the_result() {
        let rows: Vec<Value> = (0..250).map(|n| json!({"name": format!("Сервер {n}")})).collect();
        let name = |row: &Value| text(row, "name").to_owned();
        let first = window(&Value::Null, &rows, name);
        assert_eq!((first.rows.len(), first.total, first.more), (100, 250, true));
        let screen = json!({"pages": 2});
        let last = window(&screen, &rows, name);
        assert_eq!((last.rows.len(), last.more), (250, false));
        let screen = json!({"query": "СЕРВЕР 249"});
        let found = window(&screen, &rows, name);
        assert_eq!((found.rows.len(), found.more), (1, false));
        assert_eq!(found.list("", vec![], json!({}))["props"]["searchText"], "СЕРВЕР 249");
    }

    #[test]
    fn times_read_well() {
        let now = when("2026-01-02T12:00:00Z").unwrap();
        for (at, expected) in [
            ("2026-01-02T11:59:30Z", "just now"),
            ("2026-01-02T13:00:00Z", "just now"),
            ("2026-01-02T11:59:00Z", "1 minute ago"),
            ("2026-01-02T09:00:00Z", "3 hours ago"),
            ("2024-01-01T00:00:00Z", "2 years ago"),
            ("soon", "unknown time"),
        ] {
            assert_eq!(since(at, now), expected);
        }
    }

    #[test]
    fn unix_times_have_bounds() {
        assert!(moment(1_704_945_919.5).contains("2024"));
        assert_eq!((moment(0.0), moment(f64::NAN), moment(1e18)), (String::new(), String::new(), String::new()));
        assert_eq!((words("in_progress"), words("ждёт-ответа"), words("")), ("In progress".into(), "Ждёт ответа".into(), String::new()));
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