//! What the extensions of this lane share: a stack of screens, forms, confirmations and rows.
//! It grew out of the kit of the accepted lane `news-01`.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs nothing.
//!
//! A screen with `local` set searches its own `rows`; one with `server` set loads again for every
//! search.
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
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

    /// One line for a menu or a message.
    pub fn told(&self) -> String {
        format!("{}: {}", self.title, self.message)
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
    Push(Value),
    /// Leave this screen, load the one below again and show a success message there. A form that a
    /// command opened with is emptied instead.
    Done(String, String),
}

/// `After::Said` with plain texts.
pub fn said(title: &str, message: impl Into<String>) -> Result<After, Fault> {
    Ok(After::Said(title.into(), message.into()))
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

    /// The regular refresh of a command with `refreshMs`. False leaves the view as it is.
    fn tick(&self, _ctx: &ExtensionContext, _payload: &Value, _screen: &mut Value) -> impl Future<Output = bool> + Send {
        async { false }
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

/// What was kept, or null. A lost choice only means that the first entry is selected again.
pub async fn remembered(ctx: &ExtensionContext, name: &str) -> Value {
    sdk::read_store(ctx, CHOICES).await.map(|kept| kept[name].clone()).unwrap_or(Value::Null)
}

fn searches(screen: &Value) -> bool {
    screen["server"] == true || screen["local"] == true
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
    let root = if searches(screen) {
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
    if let Some(menu) = app.menu(&screen, &mut view).filter(|_| screen["fault"]["settings"] != true && page.root["type"] == "List") {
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

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::unchanged())
}

async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    if !std::path::Path::new(path).is_absolute() {
        return Err("That folder is not on this computer".into());
    }
    let reply = ctx.host("host.shell.reveal", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not show the folder")?;
    Ok(sdk::unchanged())
}

/// The text in the clipboard, or an empty one.
pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, Fault> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await.map_err(|_| Fault::titled("No Clipboard", "Tezbar could not read the clipboard."))?;
    Ok(reply.as_str().or(reply["text"].as_str()).unwrap_or_default().to_owned())
}

/// Puts text into the clipboard.
pub async fn keep(ctx: &ExtensionContext, text: &str) -> Result<(), Fault> {
    ui::checked(sdk::copy(ctx, text).await?, "Tezbar could not write to the clipboard").map(drop).map_err(Fault::from)
}

async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    Some(match verb {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => ui::copy_text(ctx, text(data, "text"), text(data, "said")).await,
        "paste" => paste(ctx, data.as_str().unwrap_or_default()).await,
        "reveal" => reveal(ctx, data.as_str().unwrap_or_default()).await,
        "settings" => open_settings(ctx).await,
        _ => return None,
    })
}

/// Form fields are named `<id>~<screen>.<round>`: the app keeps what was typed into a field of the
/// same name, also when it now belongs to another form.
fn tail(screen: &Value) -> String {
    format!("~{}.{}", screen["no"].as_u64().unwrap_or(0), screen["round"].as_u64().unwrap_or(0))
}

/// Forgets what was typed into the form of this screen.
pub fn reset(screen: &mut Value) {
    screen["values"] = Value::Null;
    screen["errors"] = Value::Null;
    screen["round"] = json!(screen["round"].as_u64().unwrap_or(0).saturating_add(1));
}

/// The payload with the names that `App` gave to its fields.
fn named(payload: &Value, screen: &Value) -> Value {
    let mut payload = payload.clone();
    let tail = tail(screen);
    if let Some(values) = payload["formValues"].as_object() {
        let plain = values.iter().map(|(name, value)| (name.strip_suffix(&tail).unwrap_or(name).to_owned(), value.clone()));
        payload["formValues"] = Value::Object(plain.collect());
    }
    payload
}

/// Answers one call of the session. `App` finds the name of the command in `payload.command`.
pub async fn serve<A: App>(app: &A, ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut payload = named(payload, &top(state));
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
            if !searches(&screen) {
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
            if screen["fault"].is_object() || !searches(&screen) {
                return Ok(sdk::unchanged());
            }
            screen["shown"] = json!(shown(&screen).saturating_add(ROWS));
            put(state, screen);
        }
        "extension:refresh-session" => {
            let mut screen = top(state);
            let changed = app.tick(ctx, payload, &mut screen).await;
            put(state, screen);
            if !changed {
                return Ok(sdk::unchanged());
            }
        }
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state))
}

/// Puts a new screen on the stack, with a number of its own.
fn push(state: &mut Value, mut screen: Value) {
    let number = state["count"].as_u64().unwrap_or(0).saturating_add(1);
    state["count"] = json!(number);
    screen["no"] = json!(number);
    if let Some(stack) = state["stack"].as_array_mut() {
        stack.push(screen);
    }
}

/// Goes back to the screen below, which has to load again.
fn leave(state: &mut Value) {
    if let Some(stack) = state["stack"].as_array_mut().filter(|s| s.len() > 1) {
        stack.pop();
        state["stale"] = json!(true);
        return;
    }
    let mut screen = top(state);
    reset(&mut screen);
    put(state, screen);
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
        "refresh" => After::Reload,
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
    let (title, message) = match after {
        After::Stay => return Ok(sdk::unchanged()),
        After::Redraw => return Ok(draw(app, state)),
        After::Said(title, message) => return Ok(with_toast(draw(app, state), &title, &message, true)),
        After::Reload => {
            load(app, ctx, payload, state).await;
            return Ok(draw(app, state));
        }
        After::Push(screen) => {
            push(state, screen);
            load(app, ctx, payload, state).await;
            return Ok(draw(app, state));
        }
        After::Changed(title, message) => {
            state["stale"] = json!(true);
            (title, message)
        }
        After::Done(title, message) => {
            leave(state);
            (title, message)
        }
    };
    load(app, ctx, payload, state).await;
    Ok(with_toast(draw(app, state), &title, &message, true))
}

/// How many rows of a `local` screen are on show.
fn shown(screen: &Value) -> usize {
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
    let query = text(screen, "query");
    let mut rows: Vec<&Value> = array(&screen["rows"]).iter().filter(|row| fits(query, &words(row))).collect();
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

/// Asks before something that cannot be undone or that starts something.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": line(title), "message": plain(message, 1500),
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

/// A token from the settings. One that cannot stand in a header or an address is refused here.
pub fn token(payload: &Value, name: &str, title: &str, how: &str) -> Result<String, Fault> {
    let token = pref(payload, name);
    if token.is_empty() {
        return Err(Fault::setup(&format!("{title} Needed"), how));
    }
    if token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Fault::setup(&format!("Check the {title}"), format!("The {title} in the settings holds characters that cannot be part of one. Copy it again.")));
    }
    Ok(token)
}

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// `1 story`, `2 stories`
pub fn count(n: usize, thing: &str) -> String {
    match thing.strip_suffix('y') {
        _ if n == 1 => format!("1 {thing}"),
        Some(stem) if !stem.ends_with('a') => format!("{n} {stem}ies"),
        _ if thing.ends_with("ch") => format!("{n} {thing}es"),
        _ => format!("{n} {thing}s"),
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Characters that turn the direction of the text around them or are not seen at all.
fn hidden(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Text of several lines from outside, without control and direction characters.
pub fn plain(raw: &str, most: usize) -> String {
    ui::bounded(raw, most).replace(hidden, "")
}

/// The same as one line.
pub fn line(raw: &str) -> String {
    ui::clean_line(raw, 600).replace(hidden, "")
}

/// Untrusted text in markdown, with its line breaks.
pub fn prose(raw: &str) -> String {
    ui::escape_markdown(&plain(raw, 60_000)).replace('\n', "  \n")
}

/// Untrusted text as a block of code that it cannot leave.
pub fn code(raw: &str, most: usize) -> String {
    let raw = plain(raw, most);
    let longest = raw.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{raw}\n{fence}")
}

/// A time as the services write it, in milliseconds.
pub fn moment(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw.trim()).ok().map(|at| at.timestamp_millis())
}

/// The day in the time zone of this computer.
pub fn day(at: i64) -> String {
    local(at, "%-d %b %Y")
}

pub fn clock(at: i64) -> String {
    local(at, "%-d %b %Y %H:%M")
}

fn local(at: i64, format: &str) -> String {
    chrono::DateTime::from_timestamp_millis(at).map(|at| at.with_timezone(&chrono::Local).format(format).to_string()).unwrap_or_default()
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// How long ago something was, in the largest whole unit.
pub fn ago(at: i64) -> String {
    match now().saturating_sub(at).max(0) / 60_000 {
        0 => "just now".into(),
        minutes @ 1..=59 => format!("{minutes}m ago"),
        minutes @ 60..=1439 => format!("{}h ago", minutes / 60),
        minutes => format!("{}d ago", minutes / 1440),
    }
}

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

pub const GREEN: &str = "#2EA043";
pub const YELLOW: &str = "#D4A017";
pub const ORANGE: &str = "#E8743B";
pub const RED: &str = "#D73A49";
pub const BLUE: &str = "#3478F6";
pub const PURPLE: &str = "#8957E5";
pub const GRAY: &str = "#8B949E";

/// A character as an icon, in a color. The app draws only some of the built-in icons.
pub fn tinted(sign: &str, color: &str) -> Value {
    json!({"source": sign, "tintColor": color})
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
        let title = line(self.title);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &line(self.subtitle), None, self.actions);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let clean = |mut accessory: Value| {
            let slot = if accessory["text"].is_string() { &mut accessory["text"] } else { &mut accessory["tag"]["value"] };
            *slot = json!(line(slot.as_str().unwrap_or_default()));
            (*slot != "").then_some(accessory)
        };
        item["props"]["accessories"] = Value::Array(self.accessories.into_iter().filter_map(clean).collect());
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

/// Sections from rows with the title of their section. Rows of one section follow each other.
pub fn sections(rows: impl IntoIterator<Item = (String, Value)>) -> Vec<Value> {
    let mut found: Vec<(String, Vec<Value>)> = vec![];
    for (title, row) in rows {
        match found.last_mut().filter(|(known, _)| *known == title) {
            Some((_, rows)) => rows.push(row),
            None => found.push((title, vec![row])),
        }
    }
    found.into_iter().map(|(title, rows)| ui::section(&title, rows)).collect()
}

fn labels(prefix: &str, rows: &[(String, String)]) -> Vec<Value> {
    rows.iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(title, value)| ui::node(&format!("{prefix}.Label"), json!({"title": line(title), "text": line(value)}), vec![]))
        .collect()
}

/// A Detail with label rows at its side. Empty values are left out.
pub fn detail(markdown: &str, facts: &[(String, String)], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    let nodes = labels("Detail.Metadata", facts);
    if !nodes.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), nodes);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, facts: &[(String, String)]) {
    const PREFIX: &str = "List.Item.Detail.Metadata";
    let mut panel = ui::node("List.Item.Detail", json!({"markdown": ui::bounded(markdown, 60_000)}), vec![]);
    let nodes = labels(PREFIX, facts);
    if !nodes.is_empty() {
        panel["metadata"] = ui::node(PREFIX, json!({}), nodes);
    }
    item["children"] = json!([panel]);
}

/// A row of a side panel.
pub fn fact(title: &str, value: impl Into<String>) -> (String, String) {
    (title.to_owned(), value.into())
}

/// How long the text beside each of `rows` rows may be, so that the view stays below the limit.
pub fn room(rows: usize) -> usize {
    (700_000 / rows.max(1)).min(20_000)
}

/// What the user typed into a form field, trimmed.
pub fn entry<'a>(payload: &'a Value, id: &str) -> &'a str {
    text(&payload["formValues"], id).trim()
}

pub fn ticked(payload: &Value, id: &str) -> bool {
    payload["formValues"][id] == true || payload["formValues"][id] == "true"
}

/// Adds an action that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: impl Into<Value>) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

/// Gives the last added action a shortcut.
pub fn key(view: &mut View, key: &str) {
    shortcut(view, &["cmd"], key);
}

pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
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
/// `options` in `extra` are pairs of value and title.
pub fn field(kind: &str, id: &str, title: &str, screen: &Value, default: Value, extra: Value) -> Value {
    let typed = &screen["values"][id];
    let name = format!("{id}{}", tail(screen));
    let mut props = json!({"id": name, "title": title, "defaultValue": if typed.is_null() { default } else { typed.clone() }});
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

/// A line of text to fill in.
pub fn input(id: &str, title: &str, screen: &Value, default: &str, placeholder: &str) -> Value {
    field("TextField", id, title, screen, json!(default), json!({"placeholder": placeholder}))
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

pub fn describe(title: &str, body: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": body}), vec![])
}

/// Keeps what was typed for the case that the attempt fails, without the fields named in `secret`.
pub fn typed(screen: &mut Value, payload: &Value, secret: &[&str]) {
    let mut values = payload["formValues"].clone();
    if let Some(values) = values.as_object_mut() {
        values.retain(|name, _| !secret.contains(&name.as_str()));
    }
    screen["values"] = values;
    screen["errors"] = Value::Null;
}

pub type Errors = Vec<(String, String)>;

/// Says which fields are wrong, if any.
pub fn check(screen: &mut Value, errors: Errors) -> Result<(), Fault> {
    let Some((_, first)) = errors.first().cloned() else { return Ok(()) };
    screen["errors"] = errors.into_iter().map(|(field, error)| (field, json!(error))).collect::<serde_json::Map<_, _>>().into();
    Err(Fault::titled("Check the Form", first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_form_keeps_what_was_typed() {
        let mut screen = json!({"no": 3});
        let payload = named(&json!({"formValues": {"url~3.0": "x", "value": "v", "key~3.0": "s3cret"}}), &screen);
        assert_eq!(payload["formValues"], json!({"url": "x", "value": "v", "key": "s3cret"}));
        typed(&mut screen, &payload, &["key"]);
        assert!(!screen.to_string().contains("s3cret"));
        assert_eq!(check(&mut screen, vec![("url".into(), "Bad".into())]).unwrap_err().message, "Bad");
        let node = field("TextField", "url", "URL", &screen, json!("d"), json!({"placeholder": "p"}));
        assert_eq!(node["props"], json!({"id": "url~3.0", "title": "URL", "defaultValue": "x", "error": "Bad", "placeholder": "p"}));
        reset(&mut screen);
        assert_eq!(field("TextField", "url", "URL", &screen, json!("d"), json!({}))["props"], json!({"id": "url~3.1", "title": "URL", "defaultValue": "d"}));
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
    }

    #[test]
    fn words_and_times() {
        assert_eq!([count(1, "branch"), count(2, "branch"), count(3, "story"), count(2, "day"), count(0, "worktree")], ["1 branch", "2 branches", "3 stories", "2 days", "0 worktrees"]);
        assert_eq!(moment("2026-03-05T12:00:00Z"), Some(1_772_712_000_000));
        assert!(moment("nonsense").is_none());
        assert_eq!([ago(now() + 90_000), ago(now() - 60_000 * 59), ago(now() - 3_600_000 * 5), ago(now() - 86_400_000 * 9)], ["just now", "59m ago", "5h ago", "9d ago"]);
        assert_eq!(line("a\u{202e}b\n\u{1b}c 🙂"), "ab c 🙂");
    }

    #[test]
    fn code_cannot_leave_its_block() {
        assert_eq!(code("a", 10), "```\na\n```");
        assert_eq!(code("x\n```\n# y", 100), "````\nx\n```\n# y\n````");
    }

    #[test]
    fn tokens_that_break_a_header_are_refused() {
        let payload = |value: &str| json!({"preferences": {"t": value}});
        assert_eq!(token(&payload(" abc "), "t", "Token", "").unwrap(), "abc");
        for bad in ["", "a b", "a\nb", "токен"] {
            assert!(token(&payload(bad), "t", "Token", "").unwrap_err().settings, "{bad}");
        }
    }
}
