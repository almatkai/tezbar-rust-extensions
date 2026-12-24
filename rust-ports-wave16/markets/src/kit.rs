//! What the extensions share: a stack of screens, cached feeds, numbers, dates and rows.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it and
//! `App::draw` turns it into a view without any I/O, so going back costs no request. Keys the
//! kit reads: `server` (each search is a new load), `local` (the extension filters itself),
//! `query`, `limit` (rows shown of a local list) and `more` (the service has another page).
//! Credentials stay in the payload and are never copied into a screen.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use std::{future::Future, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub use ui::{text, View};

pub const ROWS: usize = 100;

/// A problem the user can act on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fault {
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// Where to get what is missing: label and address.
    pub link: Option<(&'static str, &'static str)>,
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self { message, ..Self::default() }
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl Fault {
    pub fn setup(message: &str, link: Option<(&'static str, &'static str)>) -> Self {
        Self { message: message.into(), settings: true, link }
    }
}

pub enum After {
    Redraw,
    Reload,
    /// Redraw with a success message.
    Said(String),
    Push(Value),
    /// Leave this screen and load the one below again, with a success message if there is one.
    Done(Option<String>),
    /// Leave this screen and put these values into the one below, without loading it.
    Return(Value),
}

/// What the user did: the action's verb and data, and the form or menu values sent with it.
pub struct Act<'a> {
    pub verb: &'a str,
    pub data: Value,
    pub values: &'a Value,
    pub prefs: &'a Value,
}

pub trait App: Sync {
    fn home(&self, command: &str, payload: &Value) -> Value;
    /// Fetches what `screen` shows. `screen["appending"]` asks for the next page only,
    /// `screen["force"]` for data that does not come from a cache.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value, prefs: &Value) -> impl Future<Output = Result<(), Fault>> + Send;
    /// The window title and the root node.
    fn draw(&self, screen: &Value, prefs: &Value, view: &mut View) -> (String, Value);
    fn act(&self, ctx: &ExtensionContext, act: Act<'_>, screen: &mut Value) -> impl Future<Output = Result<After, Fault>> + Send;
}

// ---- Screens ----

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

async fn load<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, prefs: &Value, force: bool) {
    let mut screen = top(state);
    screen["appending"] = json!(false);
    screen["force"] = json!(force);
    screen["fault"] = match app.load(ctx, &mut screen, prefs).await {
        Ok(()) => Value::Null,
        Err(fault) => json!({"message": fault.message, "settings": fault.settings, "link": fault.link}),
    };
    screen["force"] = json!(false);
    put(state, screen);
}

fn fault_view(screen: &Value, view: &mut View) -> (String, Value) {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    if fault["settings"] == true {
        ids.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if let (Some(label), Some(url)) = (fault["link"][0].as_str(), fault["link"][1].as_str()) {
        ids.push(view.action(label, "open", url));
    }
    let title = if fault["settings"] == true { "Check the Settings" } else { "Could Not Load This" };
    let message = text(fault, "message");
    let root = if screen["server"] == true {
        // Keep the search field, so the user can also change the query.
        let empty = ui::empty("List.EmptyView", title, message, &ids);
        list(vec![empty], json!({"__hasServerSearch": true, "filtering": false}))
    } else {
        detail(&format!("# {title}\n\n{}", ui::escape_markdown(message)), &[], ids)
    };
    (title.into(), root)
}

fn draw<A: App>(app: &A, state: &mut Value, prefs: &Value) -> Value {
    let screen = top(state);
    let depth = state["stack"].as_array().map_or(0, Vec::len);
    let mut view = View::default();
    let (title, mut root) = if screen["fault"].is_object() {
        fault_view(&screen, &mut view)
    } else {
        app.draw(&screen, prefs, &mut view)
    };
    if depth > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, &title, root)
}

fn said(mut reply: Value, message: &str, success: bool) -> Value {
    let style = if success { "success" } else { "failure" };
    reply["effects"] = json!([{"kind": "toast", "style": style, "title": message}]);
    reply
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

pub async fn serve<A: App>(
    app: &A,
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let prefs = &payload["preferences"];
    match op {
        "extension:run-command" => {
            state["stack"] = json!([app.home(command, payload)]);
            load(app, ctx, state, prefs, false).await;
        }
        "extension:search-text-changed" => {
            let mut screen = top(state);
            let server = screen["server"] == true;
            if !server && screen["local"] != true {
                return Ok(sdk::unchanged());
            }
            screen["query"] = json!(ui::clean_line(text(payload, "searchText"), 300));
            screen["limit"] = json!(ROWS);
            put(state, screen);
            if server {
                // A newer search cancels this call here, so typing does not cost a request per key.
                tokio::time::sleep(Duration::from_millis(200)).await;
                load(app, ctx, state, prefs, false).await;
            }
        }
        "extension:load-more" => return more(app, ctx, state, prefs).await,
        "extension:invoke-action" => return invoke(app, ctx, payload, state).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(draw(app, state, prefs))
}

async fn more<A: App>(app: &A, ctx: &ExtensionContext, state: &mut Value, prefs: &Value) -> CoreResult {
    let mut screen = top(state);
    if screen["local"] != true && screen["more"] != true {
        return Ok(sdk::unchanged());
    }
    screen["limit"] = json!(limit(&screen) + ROWS);
    if screen["more"] == true {
        screen["appending"] = json!(true);
        if let Err(fault) = app.load(ctx, &mut screen, prefs).await {
            return Ok(ui::toast("Could not load more", &fault.message, false));
        }
        screen["appending"] = json!(false);
    }
    put(state, screen);
    Ok(draw(app, state, prefs))
}

async fn invoke<A: App>(app: &A, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let prefs = &payload["preferences"];
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(draw(app, state, prefs));
    };
    let after = match verb.as_str() {
        "open" => return ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => return ui::copy_text(ctx, text(&data, "text"), text(&data, "said")).await,
        "settings" => return open_settings(ctx).await,
        "more" => return more(app, ctx, state, prefs).await,
        "back" => {
            pop(state);
            After::Redraw
        }
        "refresh" => After::Reload,
        "push" => After::Push(data),
        _ => {
            let mut screen = top(state);
            let act = Act { verb: &verb, data, values: &payload["formValues"], prefs };
            let result = app.act(ctx, act, &mut screen).await;
            put(state, screen);
            match result {
                Ok(after) => after,
                Err(fault) => return Ok(said(draw(app, state, prefs), &fault.message, false)),
            }
        }
    };
    let mut message = None;
    match after {
        After::Redraw => {}
        After::Reload => load(app, ctx, state, prefs, true).await,
        After::Said(title) => message = Some(title),
        After::Push(screen) => {
            if let Some(stack) = state["stack"].as_array_mut() {
                stack.push(screen);
            }
            load(app, ctx, state, prefs, false).await;
        }
        After::Done(title) => {
            pop(state);
            load(app, ctx, state, prefs, true).await;
            message = title;
        }
        After::Return(values) => {
            pop(state);
            let mut screen = top(state);
            for (name, value) in values.as_object().into_iter().flatten() {
                screen[name] = value.clone();
            }
            put(state, screen);
        }
    }
    let reply = draw(app, state, prefs);
    Ok(match message {
        Some(title) => said(reply, &title, true),
        None => reply,
    })
}

/// Asks before something that cannot be undone.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": ui::clean_line(title, 200), "message": ui::bounded(message, 1500),
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", question).await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

// ---- Data ----

pub fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A finite number, also when the service sends it as text.
pub fn num(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|n| n.is_finite())
}

/// A string or a number as one clean line; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(s) => ui::clean_line(s, 1000),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The first of these that says something.
pub fn first<const N: usize>(options: [String; N]) -> String {
    options.into_iter().find(|text| !text.is_empty()).unwrap_or_default()
}

/// A trimmed preference; empty when it is not set.
pub fn pref<'a>(prefs: &'a Value, name: &str) -> &'a str {
    text(prefs, name).trim()
}

pub fn query(pairs: &[(&str, &str)]) -> String {
    let encode = sdk::encode_form_query;
    pairs.iter().map(|(name, value)| format!("{}={}", encode(name), encode(value))).collect::<Vec<_>>().join("&")
}

/// Every word of `query` has to appear somewhere in `parts`, in any order.
pub fn matches(query: &str, parts: &[&str]) -> bool {
    let hay = parts.join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
}

pub fn limit(screen: &Value) -> usize {
    screen["limit"].as_u64().map_or(ROWS, |n| n as usize)
}

/// What a feed said, from the network or from the last time it answered.
pub struct Feed {
    pub data: Value,
    /// Why a newer version could not be loaded.
    pub failed: Option<String>,
}

/// A public feed with a private copy on disk. The copy answers while it is younger than
/// `minutes`, and also when the network fails. `shape` keeps what the extension needs and
/// refuses anything that could not be shown.
pub async fn feed(
    ctx: &ExtensionContext,
    (store, url): (&str, &str),
    minutes: i64,
    force: bool,
    shape: fn(&Value) -> Result<Value, String>,
) -> Result<Feed, String> {
    let saved = sdk::read_store(ctx, store).await.unwrap_or_default();
    let known = saved["data"].is_object();
    let age = Utc::now().timestamp() - saved["at"].as_i64().unwrap_or(0);
    if known && !force && (0..minutes * 60).contains(&age) {
        return Ok(Feed { data: saved["data"].clone(), failed: None });
    }
    match web::Request::get(url).json().await.and_then(|raw| shape(&raw)) {
        Ok(data) => {
            let copy = json!({"at": Utc::now().timestamp(), "data": data});
            // Without a copy the next opening is slower; the answer itself is still good.
            let _ = sdk::update_store(ctx, store, move |stored| {
                *stored = copy;
                Ok(())
            })
            .await;
            Ok(Feed { data, failed: None })
        }
        Err(error) if known => Ok(Feed { data: saved["data"].clone(), failed: Some(error) }),
        Err(error) => Err(error),
    }
}

/// Runs `work` for all items at once and keeps their order. A crashed one is `None`.
pub async fn fan_out<T: Send, R: Send + 'static, F: Future<Output = R> + Send + 'static>(
    items: Vec<T>,
    work: impl Fn(T) -> F + Send,
) -> Vec<Option<R>> {
    let tasks: Vec<_> = items.into_iter().map(|item| tokio::spawn(work(item))).collect();
    let mut results = vec![];
    for task in tasks {
        results.push(task.await.ok());
    }
    results
}

/// Remembers a choice for the next time.
pub async fn remember(ctx: &ExtensionContext, name: &'static str, value: Value) -> Result<(), String> {
    sdk::update_store(ctx, "choices", move |store| {
        store[name] = value;
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn choices(ctx: &ExtensionContext) -> Value {
    sdk::read_store(ctx, "choices").await.unwrap_or_default()
}

// ---- Numbers and dates ----

/// `1234.5` with two digits is `1,234.50`.
pub fn grouped(value: f64, digits: usize) -> String {
    let plain = format!("{:.*}", digits, value.abs());
    let (whole, rest) = plain.split_at(plain.find('.').unwrap_or(plain.len()));
    let mut out = String::new();
    if value < 0.0 && plain.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out + rest
}

/// The sign that goes before an amount. Currencies without a well-known one use their code.
fn sign(code: &str) -> Option<&'static str> {
    Some(match code {
        "USD" => "$",
        "EUR" => "\u{20ac}",
        "GBP" => "\u{a3}",
        "JPY" => "\u{a5}",
        "INR" => "\u{20b9}",
        "KRW" => "\u{20a9}",
        "ILS" => "\u{20aa}",
        "VND" => "\u{20ab}",
        "CNY" => "CN\u{a5}",
        "BRL" => "R$",
        "CAD" => "CA$",
        "AUD" => "A$",
        "NZD" => "NZ$",
        "HKD" => "HK$",
        "TWD" => "NT$",
        "MXN" => "MX$",
        _ => return None,
    })
}

/// An amount that is already formatted, with its currency: `-$1.50`, `KZT 1.50`.
pub fn with_currency(amount: &str, code: &str) -> String {
    let code = ui::clean_line(code, 12).to_uppercase();
    let (minus, plain) = amount.strip_prefix('-').map_or(("", amount), |rest| ("-", rest));
    match sign(&code) {
        Some(sign) => format!("{minus}{sign}{plain}"),
        None if code.is_empty() => amount.to_owned(),
        None => format!("{code} {amount}"),
    }
}

pub fn cash(value: f64, code: &str) -> String {
    with_currency(&grouped(value, 2), code)
}

pub fn dollars(value: f64) -> String {
    cash(value, "USD")
}

/// A number with the digits that matter: up to six decimals, or six significant digits below one.
/// At least two decimals are kept.
pub fn fine(value: f64) -> String {
    let size = value.abs();
    let digits = if size > 0.0 && size < 1.0 { (6 + (-size.log10()) as usize).min(24) } else { 6 };
    let shown = grouped(value, digits);
    let Some(point) = shown.find('.') else { return shown };
    let keep = shown.trim_end_matches('0').len().max(point + 3);
    shown[..keep].to_owned()
}

/// A change such as `+1.50%`. A change that rounds to nothing has no sign.
pub fn percent(value: f64, digits: usize) -> String {
    let number = grouped(value, digits);
    let plus = value > 0.0 && number.bytes().any(|b| (b'1'..=b'9').contains(&b));
    format!("{}{number}%", if plus { "+" } else { "" })
}

/// Large counts in short: `1.2M`.
pub fn short(value: f64) -> String {
    match value.abs() {
        n if n >= 999_950_000_000.0 => format!("{:.1}T", value / 1e12),
        n if n >= 999_950_000.0 => format!("{:.1}B", value / 1e9),
        n if n >= 999_950.0 => format!("{:.1}M", value / 1e6),
        _ => grouped(value, 0),
    }
}

/// A positive amount as typed, in plain digits with a point. Understands `1,234.50`, `1 234,5`
/// and `12,5`; a comma before exactly three digits separates thousands.
pub fn amount(raw: &str) -> Option<String> {
    let typed: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let typed = typed.strip_prefix('+').unwrap_or(&typed);
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let thousands = |s: &str| {
        let mut groups = s.split(',');
        let head = groups.next().unwrap_or_default();
        (1..=3).contains(&head.len()) && head != "0" && digits(head) && groups.all(|g| g.len() == 3 && digits(g))
    };
    let (whole, fraction) = match (typed.split_once('.'), typed.split_once(',')) {
        (Some((whole, fraction)), _) if digits(whole) || thousands(whole) => (whole, fraction),
        (None, Some(_)) if thousands(typed) => (typed, ""),
        (None, Some((whole, fraction))) => (whole, fraction),
        (None, None) => (typed, ""),
        _ => return None,
    };
    let whole = whole.replace(',', "");
    if !digits(&whole) || !digits(fraction) || whole.len() > 18 || fraction.len() > 18 {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let plain = if fraction.is_empty() { whole.to_owned() } else { format!("{whole}.{fraction}") };
    plain.bytes().any(|b| (b'1'..=b'9').contains(&b)).then_some(plain)
}

pub fn date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()
}

/// `2026-12-23` as `Dec 23, 2026`; anything else unchanged.
pub fn day(raw: &str) -> String {
    date(raw).map_or_else(|| ui::clean_line(raw, 60), |d| d.format("%b %-d, %Y").to_string())
}

/// A moment in local time.
pub fn moment(raw: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string())
        .unwrap_or_else(|_| ui::clean_line(raw, 60))
}

// ---- Views ----

pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub icon: Value,
    pub notes: Vec<String>,
    pub keywords: Vec<String>,
    pub actions: Vec<String>,
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self { id: "", title: "", subtitle: "", icon: Value::Null, notes: vec![], keywords: vec![], actions: vec![] }
    }
}

impl Row<'_> {
    pub fn build(self) -> Value {
        let title = ui::clean_line(self.title, 300);
        let title = if title.is_empty() { "Untitled" } else { &title };
        let mut item = ui::list_item(self.id, title, &ui::clean_line(self.subtitle, 300), None, self.actions);
        if !self.icon.is_null() {
            item["props"]["icon"] = self.icon;
        }
        let notes = self.notes.iter().filter(|n| !n.is_empty()).map(|n| json!({"text": ui::clean_line(n, 200)}));
        item["props"]["accessories"] = notes.collect();
        if !self.keywords.is_empty() {
            item["props"]["keywords"] = json!(self.keywords);
        }
        item
    }
}

/// A picture from the web, or a character when there is none.
pub fn picture(url: &str, fallback: &str) -> Value {
    json!(web::safe_link(url).filter(|u| u.starts_with("https:")).unwrap_or_else(|| fallback.into()))
}

pub fn list(children: Vec<Value>, props: Value) -> Value {
    ui::node("List", props, children)
}

/// The properties of a list that the extension filters itself.
pub fn own_search(placeholder: &str, more: bool) -> Value {
    json!({"__hasServerSearch": true, "filtering": false, "searchBarPlaceholder": placeholder, "pagination": {"hasMore": more}})
}

pub enum Meta {
    Label(&'static str, String),
    Tags(&'static str, Vec<(String, &'static str)>),
    Link(&'static str, String, String),
    Rule,
}

/// Empty labels and unsafe links are left out.
fn panel(prefix: &str, rows: &[Meta]) -> Value {
    let node = |kind: &str, props: Value, children| ui::node(&format!("{prefix}.{kind}"), props, children);
    let children = rows
        .iter()
        .filter_map(|row| {
            Some(match row {
                Meta::Label(_, value) if value.is_empty() => return None,
                Meta::Label(title, value) => node("Label", json!({"title": title, "text": ui::clean_line(value, 1000)}), vec![]),
                Meta::Tags(_, tags) if tags.is_empty() => return None,
                Meta::Tags(title, tags) => {
                    let tag = |(text, color): &(String, &str)| node("TagList.Item", json!({"text": text, "color": color}), vec![]);
                    node("TagList", json!({"title": title}), tags.iter().map(tag).collect())
                }
                Meta::Link(title, text, url) => {
                    node("Link", json!({"title": title, "text": text, "target": web::safe_link(url)?}), vec![])
                }
                Meta::Rule => node("Separator", json!({}), vec![]),
            })
        })
        .collect();
    ui::node(prefix, json!({}), children)
}

/// A Detail with facts at its side.
pub fn detail(markdown: &str, rows: &[Meta], actions: Vec<String>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": ui::bounded(markdown, 400_000), "actionIds": actions}), vec![]);
    if !rows.is_empty() {
        root["metadata"] = panel("Detail.Metadata", rows);
    }
    root
}

/// The side panel of a list item, for a List with `isShowingDetail`.
pub fn aside(item: &mut Value, markdown: &str, rows: &[Meta]) {
    let mut side = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    if !rows.is_empty() {
        side["metadata"] = panel("List.Item.Detail.Metadata", rows);
    }
    item["children"] = json!([side]);
}

fn key(view: &mut View, modifiers: &[&str], key: &str) {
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

/// Marks the last added action as one that destroys something.
pub fn danger(view: &mut View, title: &str, verb: &str, data: Value) -> String {
    let id = view.action(title, verb, data);
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
    id
}

/// A form field. Its value stays with the app; `value` is only where it starts.
pub fn field(kind: &str, id: &str, title: &str, value: Value, extra: Value) -> Value {
    let mut props = json!({"id": id, "title": title, "defaultValue": value});
    for (name, value) in extra.as_object().into_iter().flatten() {
        props[name] = value.clone();
    }
    ui::node(&format!("Form.{kind}"), props, vec![])
}

pub fn select(id: &str, title: &str, value: &str, options: &[(String, String)]) -> Value {
    let mut node = field("Dropdown", id, title, json!(value), json!({}));
    let option = |(value, title): &(String, String)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    node["children"] = options.iter().map(option).collect();
    node
}

pub fn form(children: Vec<Value>, actions: Vec<String>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), children)
}

/// Line colours and the marks that name them in the text below a chart. The app draws no text
/// inside an SVG image.
pub const LINES: [(&str, &str); 6] = [
    ("#3b82f6", "\u{1f535}"),
    ("#22c55e", "\u{1f7e2}"),
    ("#f59e0b", "\u{1f7e0}"),
    ("#a855f7", "\u{1f7e3}"),
    ("#ef4444", "\u{1f534}"),
    ("#92400e", "\u{1f7e4}"),
];

/// Lines over time as a markdown image, scaled to what they show. Empty when nothing has two
/// points. Each line may start with a number of missing points, so that all end together.
pub fn chart(name: &str, lines: &[Vec<f64>]) -> String {
    let (width, height, edge) = (720.0, 240.0, 10.0);
    let all = || lines.iter().filter(|l| l.len() > 1).flatten().copied().filter(|v| v.is_finite());
    let (low, high) = all().fold((f64::MAX, f64::MIN), |(low, high), v| (low.min(v), high.max(v)));
    if low > high {
        return String::new();
    }
    let spread = if high > low { high - low } else { 1.0 };
    let longest = lines.iter().map(Vec::len).max().unwrap_or(2);
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">");
    for step in 0..=4 {
        let y = edge + f64::from(step) / 4.0 * (height - 2.0 * edge);
        svg += &format!("<path d=\"M0 {y:.0}H{width}\" stroke=\"#8a8a8a\" stroke-opacity=\"0.35\"/>");
    }
    for (line, (color, _)) in lines.iter().zip(LINES.iter().cycle()).filter(|(l, _)| l.len() > 1) {
        let missing = longest - line.len();
        let points: Vec<String> = line
            .iter()
            .enumerate()
            .filter(|(_, v)| v.is_finite())
            .map(|(index, value)| {
                let x = edge + (missing + index) as f64 / (longest - 1) as f64 * (width - 2.0 * edge);
                let y = height - edge - (value - low) / spread * (height - 2.0 * edge);
                format!("{x:.1} {y:.1}")
            })
            .collect();
        svg += &format!("<path d=\"M{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"3\" stroke-linejoin=\"round\"/>", points.join("L"));
    }
    svg += "</svg>";
    format!("![{}](data:image/svg+xml;base64,{})", ui::escape_markdown(name), STANDARD.encode(svg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_amounts_are_read_as_meant() {
        for (raw, expected) in [
            ("1", "1"), ("0012.50", "12.50"), ("1,234.5", "1234.5"), ("1 234,5", "1234.5"), ("12,5", "12.5"),
            ("1,234", "1234"), ("0,125", "0.125"), ("1,234,567", "1234567"), (".5", "0.5"), ("+3", "3"), ("7.", "7"),
        ] {
            assert_eq!(amount(raw).as_deref(), Some(expected), "{raw}");
        }
        for bad in ["", "0", "0.00", "-1", "abc", "1.2.3", "1,23.4", "1,2,3", "٣", "1e5", "NaN", "9999999999999999999", "💰"] {
            assert_eq!(amount(bad), None, "{bad}");
        }
    }

    #[test]
    fn numbers_are_grouped_and_signed() {
        assert_eq!(grouped(1234567.891, 2), "1,234,567.89");
        assert_eq!(grouped(-999.0, 0), "-999");
        assert_eq!(grouped(-0.001, 2), "0.00");
        assert_eq!(dollars(-1234.5), "-$1,234.50");
        assert_eq!((cash(-1234.5, "eur"), cash(5.0, "KZT"), cash(1.0, "")), ("-\u{20ac}1,234.50".into(), "KZT 5.00".into(), "1.00".into()));
        let shown = [47730.0, 1.5, 0.000003912, 0.25, 0.0, 1551.2212, -0.5, 5e-324].map(fine);
        assert_eq!(shown, ["47,730.00", "1.50", "0.000003912", "0.25", "0.00", "1,551.2212", "-0.50", "0.00"]);
        assert_eq!((percent(1.5, 2), percent(0.001, 2), percent(-3.0, 1)), ("+1.50%".into(), "0.00%".into(), "-3.0%".into()));
        assert_eq!((short(12.0), short(386_862_962.0), short(999_999.0)), ("12".into(), "386.9M".into(), "1.0M".into()));
        assert_eq!((num(&json!("1.5")), num(&json!("NaN")), num(&json!(null))), (Some(1.5), None, None));
    }

    #[test]
    fn dates_survive_nonsense() {
        assert_eq!(day("2026-12-23T10:00:00Z"), "Dec 23, 2026");
        assert_eq!(day("завтра после обеда"), "завтра после обеда");
        assert_eq!(moment("later"), "later");
    }

    #[test]
    fn a_search_needs_every_word() {
        assert!(matches("64gb trident", &["G.Skill Trident Z5", "64GB"]));
        assert!(matches("память", &["Память DDR5"]) && matches("", &[]));
        assert!(!matches("trident 32gb", &["Trident 64GB"]));
    }

    #[test]
    fn a_chart_is_drawn_only_from_real_lines() {
        assert_eq!(chart("x", &[vec![], vec![1.0]]), "");
        for line in [vec![1.0, 1.0], vec![1.0, f64::NAN, 3.0]] {
            let image = chart("x", &[line]);
            let raw = image.split_once("base64,").unwrap().1.trim_end_matches(')');
            let svg = String::from_utf8(STANDARD.decode(raw).unwrap()).unwrap();
            assert!(svg.ends_with("</svg>") && !svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        }
    }
}
