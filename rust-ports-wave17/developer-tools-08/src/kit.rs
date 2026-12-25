//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs nothing.
//!
//! A screen with `local` set searches its own `rows`; one with `server` set loads again for every
//! search. `next` holds what `App::more` needs for the following page, or null after the last one.
//! `again` is set while a screen loads because the user asked for a refresh.
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub use ui::{text, View};

pub const ROWS: usize = 100;
/// Further pages are fetched up to here, because the app limits the size of a view.
pub const MOST: usize = 600;

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// What helps: label, verb and data of an action.
    pub help: Vec<(String, String, Value)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self::titled("Something Went Wrong", message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn unknown() -> Self {
        "That action is not available any more. Refresh and try again.".into()
    }

    pub fn titled(title: &str, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), settings: false, help: vec![] }
    }

    pub fn setup(title: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::titled(title, message) }
    }

    pub fn with(mut self, label: &str, verb: &str, data: impl Into<Value>) -> Self {
        self.help.push((label.into(), verb.into(), data.into()));
        self
    }

    fn json(&self) -> Value {
        json!({"title": self.title, "message": self.message, "settings": self.settings, "help": self.help})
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
    /// Something was changed, but not all of it worked: load again and show a failure message.
    Partly(String, String),
    Push(Value),
    /// Leave this screen, load the one below again and show a success message there.
    Done(String, String),
    /// Begin again with this screen and a success message.
    Start(Value, String, String),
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
    /// The first screen of `payload.command`.
    fn home(&self, payload: &Value) -> Value;

    /// Fetches what `screen` shows.
    fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;

    /// Fetches the page after `screen.next`.
    fn more(&self, _ctx: &ExtensionContext, _payload: &Value, _screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send {
        async { Ok(()) }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page;

    /// The dropdown of a list whose choice is part of the search. It stays when the search fails,
    /// because the way out may be another choice.
    fn menu(&self, _screen: &Value, _view: &mut View) -> Option<Value> {
        None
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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    let mut screen = top(state);
    screen["fault"] = match app.load(ctx, payload, &mut screen).await {
        Ok(()) => Value::Null,
        Err(fault) => fault.json(),
    };
    screen["again"] = Value::Null;
    put(state, screen);
}

const CHOICES: &str = "choices";

/// Keeps something for the next time under a name; see `remembered`.
pub async fn remember(ctx: &ExtensionContext, name: &str, value: Value) -> Result<(), String> {
    let name = name.to_owned();
    let edit = move |kept: &mut Value| {
        if let Some(fields) = kept.as_object_mut() {
            fields.insert(name, value);
        }
        Ok(())
    };
    sdk::update_store(ctx, CHOICES, edit).await.map(drop)
}

/// What the user chose last time, for example in a dropdown made with `keep`.
pub async fn remembered(ctx: &ExtensionContext, name: &str) -> Option<String> {
    // A lost choice only means that the first entry is selected again.
    sdk::read_store(ctx, CHOICES).await.ok()?[name].as_str().map(str::to_owned)
}

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![];
    if fault["settings"] == true {
        ids.push(view.action("Open Settings", "settings", Value::Null));
    }
    for help in array(&fault["help"]) {
        if let (Some(label), Some(verb)) = (help[0].as_str(), help[1].as_str()) {
            ids.push(view.action(label, verb, help[2].clone()));
        }
    }
    let again = refresh(view);
    let place = if fault["settings"] == true { ids.len() } else { 0 };
    ids.insert(place, again);
    let (title, message) = (text(fault, "title"), text(fault, "message"));
    let root = if screen["server"] == true || screen["local"] == true {
        // Keep the search field, so the user can also change the query.
        list(vec![ui::empty("List.EmptyView", title, message, &ids)], searched("", screen, false))
    } else {
        let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), prose(message));
        ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![])
    };
    Page::new(title, root)
}

fn draw<A: App>(app: &A, state: &mut Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let mut page: Page = if screen["fault"].is_object() { fault_page(&screen, &mut view) } else { app.draw(&screen, &mut view) };
    if let Some(menu) = app.menu(&screen, &mut view).filter(|_| screen["fault"]["settings"] != true) {
        page.root["props"]["searchBarAccessory"] = menu;
    }
    if depth > 1 {
        page.root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &page.title, page.root)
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

async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::unchanged())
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

/// Answers one call of the session. `App` finds the name of the command in `payload.command`.
pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut payload = payload.clone();
    if let Some(fields) = payload.as_object_mut() {
        fields.insert("command".into(), command.into());
    }
    let payload = &payload;
    match op {
        "extension:run-command" => {
            *state = json!({"stack": [app.home(payload)]});
            load(app, ctx, payload, state).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            if screen["server"] != true && screen["local"] != true {
                return Ok(sdk::unchanged());
            }
            let fetch = screen["server"] == true;
            screen["query"] = json!(ui::bounded(text(payload, "searchText"), 4000));
            screen["shown"] = Value::Null;
            put(state, screen);
            if fetch {
                load(app, ctx, payload, state).await;
            }
        }
        "extension:load-more" => {
            let mut screen = top(state);
            if screen["fault"].is_object() || screen["local"] != true && screen["server"] != true {
                return Ok(sdk::unchanged());
            }
            if !screen["next"].is_null() {
                if let Err(fault) = app.more(ctx, payload, &mut screen).await {
                    return Ok(with_toast(draw(app, state), &fault.title, &fault.message, false));
                }
                if array(&screen["rows"]).len() >= MOST {
                    screen["next"] = Value::Null;
                }
            }
            screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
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
        return done;
    }
    let after = match verb.as_str() {
        "back" => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
            }
            // Something below was changed from a screen above it.
            if state["stale"].take() == true { After::Reload } else { After::Redraw }
        }
        "refresh" => {
            let mut screen = top(state);
            screen["again"] = json!(true);
            put(state, screen);
            After::Reload
        }
        "push" => After::Push(data),
        // A dropdown: remember the choice, then redraw, or load again if the choice is part of the search.
        "set" | "set-load" => {
            let value = payload["formValues"]["value"].clone();
            if let Some(name) = data["keep"].as_str() {
                remember(ctx, name, value.clone()).await?;
            }
            let mut screen = top(state);
            screen[text(&data, "key")] = value;
            screen["shown"] = Value::Null;
            put(state, screen);
            if verb == "set" { After::Redraw } else { After::Reload }
        }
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
            load(app, ctx, payload, state).await;
            draw(app, state)
        }
        After::Changed(title, message) => {
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Partly(title, message) => {
            load(app, ctx, payload, state).await;
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, false)
        }
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, payload, state).await;
            draw(app, state)
        }
        After::Done(title, message) => {
            if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
                stack.pop();
                state["stale"] = json!(true);
            }
            load(app, ctx, payload, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
        After::Start(screen, title, message) => {
            *state = json!({"stack": [screen]});
            load(app, ctx, payload, state).await;
            with_toast(draw(app, state), &title, &message, true)
        }
    })
}

/// How many rows of a `local` screen are on show.
pub fn shown(screen: &Value) -> usize {
    screen["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(ROWS)
}

/// Whether `words` holds every word of the search.
pub fn fits(query: &str, words: &str) -> bool {
    let words = words.to_lowercase();
    query.to_lowercase().split_whitespace().all(|part| words.contains(part))
}

/// For a screen with `local` set: the rows that contain every typed word, as many as are on
/// screen, and whether there are more.
pub fn matching(screen: &Value, words: impl Fn(&Value) -> String) -> (Vec<&Value>, bool) {
    chosen(screen, |row| fits(text(screen, "query"), &words(row)))
}

/// The same for the rows that pass `test`.
pub fn chosen(screen: &Value, test: impl Fn(&Value) -> bool) -> (Vec<&Value>, bool) {
    let mut rows: Vec<&Value> = array(&screen["rows"]).iter().filter(|row| test(row)).collect();
    let more = rows.len() > shown(screen);
    rows.truncate(shown(screen));
    (rows, more)
}

/// The list properties of a screen with `local` or `server` set.
pub fn searched(placeholder: &str, screen: &Value, more: bool) -> Value {
    json!({
        "__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": placeholder,
        "searchText": text(screen, "query"), "pagination": {"hasMore": more},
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

/// A setting without spaces around it.
pub fn pref(payload: &Value, name: &str) -> String {
    text(&payload["preferences"], name).trim().to_owned()
}

/// The rows saved on this computer under `store`. A damaged file is an error, never an empty list.
pub async fn saved(ctx: &ExtensionContext, store: &str) -> Result<Vec<Value>, String> {
    let kept = sdk::read_store(ctx, store).await.map_err(|_| damaged())?;
    rows_of(&kept)
}

fn damaged() -> String {
    "What this extension saved on this computer cannot be read. Nothing was changed.".into()
}

fn rows_of(kept: &Value) -> Result<Vec<Value>, String> {
    match kept.get("rows") {
        None => Ok(vec![]),
        Some(Value::Array(rows)) => Ok(rows.clone()),
        Some(_) => Err(damaged()),
    }
}

/// Changes the rows saved under `store`. An error leaves them as they were.
pub async fn change(
    ctx: &ExtensionContext,
    store: &str,
    edit: impl FnOnce(&mut Vec<Value>) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let edit = move |saved: &mut Value| {
        let mut rows = rows_of(saved)?;
        edit(&mut rows)?;
        *saved = json!({"rows": rows});
        Ok(())
    };
    sdk::update_store(ctx, store, edit).await.map(drop)
}

/// Milliseconds since 1970.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// How often and how recently something was opened. After ten days a visit counts half as much.
pub fn frecency(row: &Value, now: i64) -> f64 {
    let days = now.saturating_sub(row["visitedAt"].as_i64().unwrap_or(now)).max(0) as f64 / 86_400_000.0;
    row["score"].as_f64().unwrap_or_default() * 0.5_f64.powf(days / 10.0)
}

/// Counts a visit in the fields that `frecency` reads.
pub fn visited(row: &mut serde_json::Map<String, Value>) {
    let now = now();
    let score = frecency(&Value::Object(row.clone()), now) + 1.0;
    row.insert("score".into(), json!(score));
    row.insert("visitedAt".into(), json!(now));
}

/// `just now`, `5 minutes ago`, `2 days ago`
pub fn ago(then: i64, now: i64) -> String {
    let minutes = now.saturating_sub(then).max(0) / 60_000;
    let (amount, unit) = match minutes {
        0 => return "just now".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        1440..43_200 => (minutes / 1440, "day"),
        43_200..525_600 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    format!("{} ago", count(amount.unsigned_abs(), unit))
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// `1 story`, `2 stories`
pub fn count(n: u64, thing: &str) -> String {
    match thing.strip_suffix('y') {
        _ if n == 1 => format!("1 {thing}"),
        Some(stem) if !stem.ends_with('a') => format!("{n} {stem}ies"),
        _ if thing.ends_with("ch") => format!("{n} {thing}es"),
        _ => format!("{n} {thing}s"),
    }
}

/// Untrusted text in markdown, with its line breaks.
pub fn prose(raw: &str) -> String {
    ui::escape_markdown(raw).replace('\n', "  \n")
}

/// A code block that `raw` cannot break out of.
pub fn fenced(raw: &str, language: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in raw.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    let language: String = language.chars().filter(|c| c.is_alphanumeric() || "+-#".contains(*c)).take(30).collect();
    format!("{fence}{language}\n{}\n{fence}", raw.trim_end_matches('\n'))
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

/// The app draws only some of the built-in icons, so these are characters.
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
        let shown: Vec<Value> =
            self.accessories.into_iter().filter(|a| a["text"].as_str().or(a["tag"]["value"].as_str()).is_some_and(|s| !s.is_empty())).collect();
        item["props"]["accessories"] = Value::Array(shown);
        item
    }
}

/// `rows` in a list, or the reason why there are none.
pub fn rows_or(mut rows: Vec<Value>, title: &str, message: &str, actions: &[String]) -> Vec<Value> {
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", title, message, actions));
    }
    rows
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

fn labels(prefix: &str, rows: &[(&str, String)]) -> Vec<Value> {
    rows.iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| ui::node(&format!("{prefix}.Label"), json!({"title": title, "text": ui::clean_line(value, 1000)}), vec![]))
        .collect()
}

/// A Detail with label rows at its side. Empty values are left out.
pub fn detail(markdown: &str, facts: &[(&str, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    let nodes = labels("Detail.Metadata", facts);
    if !nodes.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: &[(&str, String)]) {
    const PREFIX: &str = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 60_000)}), vec![]);
    let nodes = labels(PREFIX, facts);
    if !nodes.is_empty() {
        panel["metadata"] = ui::node(PREFIX, json!({}), nodes);
    }
    item["children"] = json!([panel]);
}

/// How long the text beside each of `rows` rows may be, so that the view stays below the limit.
pub fn room(rows: usize) -> usize {
    (1_200_000 / rows.max(1)).min(60_000)
}

/// What the user typed into a form field, trimmed.
pub fn entry<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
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
pub struct Choice<'a> {
    pub tooltip: &'a str,
    pub key: &'a str,
    pub selected: &'a str,
    /// Load again instead of only drawing again.
    pub reload: bool,
    /// The name under which the choice is also kept for the next time; see `remembered`.
    pub keep: Option<&'a str>,
}

impl Choice<'_> {
    pub fn build(self, view: &mut View, options: &[(String, String)]) -> Value {
        let mut node = view.dropdown(self.tooltip, self.selected, "", options.iter().map(|(value, title)| (value.as_str(), title.as_str())));
        let id = view.callback(if self.reload { "set-load" } else { "set" }, json!({"key": self.key, "keep": self.keep}));
        node["props"]["actionId"] = json!(id);
        node
    }
}

/// The same choices with fixed texts.
pub fn options(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(value, title)| ((*value).to_owned(), (*title).to_owned())).collect()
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

/// Keeps what was typed for the case that the attempt fails.
pub fn typed(screen: &mut Value, payload: &Value) {
    screen["values"] = payload["formValues"].clone();
    screen["errors"] = Value::Null;
}

/// Keeps what was typed and says which fields are wrong.
pub fn invalid(screen: &mut Value, payload: &Value, errors: &[(&str, String)]) -> Fault {
    typed(screen, payload);
    screen["errors"] = errors.iter().map(|(field, error)| ((*field).to_owned(), json!(error))).collect::<serde_json::Map<_, _>>().into();
    Fault::titled("Check the Form", errors.first().map(|(_, e)| e.clone()).unwrap_or_default())
}

/// Runs the jobs, at most `wide` at the same time, and keeps their order.
pub async fn side_by_side<T: Send + 'static, F: Future<Output = T> + Send + 'static>(jobs: Vec<F>, wide: usize) -> Vec<Option<T>> {
    let mut results: Vec<Option<T>> = jobs.iter().map(|_| None).collect();
    let mut waiting = jobs.into_iter().enumerate();
    let mut running = tokio::task::JoinSet::new();
    loop {
        while running.len() < wide.max(1) {
            let Some((place, job)) = waiting.next() else { break };
            running.spawn(async move { (place, job.await) });
        }
        match running.join_next().await {
            Some(Ok((place, done))) => {
                if let Some(slot) = results.get_mut(place) {
                    *slot = Some(done);
                }
            }
            Some(Err(_)) => {}
            None => return results,
        }
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_form_keeps_what_was_typed() {
        let mut screen = json!({});
        let fault = invalid(&mut screen, &json!({"formValues": {"url": "x"}}), &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
    }

    #[test]
    fn local_search_needs_every_word_and_pages() {
        let rows: Vec<Value> = (0..250).map(|n| json!({"n": format!("Анна {n}")})).collect();
        let mut screen = json!({"local": true, "rows": rows});
        let words = |row: &Value| text(row, "n").to_owned();
        assert_eq!((matching(&screen, words).0.len(), matching(&screen, words).1), (ROWS, true));
        screen["shown"] = json!(300);
        assert_eq!((matching(&screen, words).0.len(), matching(&screen, words).1), (250, false));
        screen["query"] = json!("24 анна");
        assert_eq!(matching(&screen, words).0.len(), 13);
        screen["query"] = json!("24 \u{1F600}");
        assert!(matching(&screen, words).0.is_empty());
    }

    #[test]
    fn code_cannot_leave_its_block() {
        assert_eq!(fenced("a\n", "diff"), "```diff\na\n```");
        assert_eq!(fenced("a\n````\nb", "c#`\n"), "`````c#\na\n````\nb\n`````");
    }

    #[test]
    fn numbers_agree_with_their_noun() {
        assert_eq!([count(1, "library"), count(2, "library"), count(2, "day"), count(0, "branch")], ["1 library", "2 libraries", "2 days", "0 branches"]);
    }

    #[test]
    fn ages_are_readable() {
        let minute = 60_000;
        for (age, expected) in [(0, "just now"), (-5, "just now"), (minute, "1 minute ago"), (125 * minute, "2 hours ago"), (3000 * minute, "2 days ago")] {
            assert_eq!(ago(0, age), expected);
        }
        assert!(ago(i64::MIN, i64::MAX).ends_with("years ago"));
    }

    #[test]
    fn a_damaged_store_is_an_error() {
        assert_eq!(rows_of(&json!({})), Ok(vec![]));
        assert!(rows_of(&json!({"rows": "x"})).is_err());
    }

    #[tokio::test]
    async fn jobs_keep_their_order() {
        let job = |n: u64| async move {
            tokio::time::sleep(std::time::Duration::from_millis(20 - 4 * n)).await;
            n
        };
        assert_eq!(side_by_side((0..5).map(job).collect(), 2).await, (0..5).map(Some).collect::<Vec<_>>());
    }
}
