//! What the media extensions share: values from outside, page loading, screens and rows.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Position, Url};

// ---- Values from outside ----

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A number, also when a service sends it as text such as "1,204".
pub fn num(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.replace(',', "").trim().parse().ok())
        .filter(|n| n.is_finite())
}

pub fn int(value: &Value) -> Option<i64> {
    num(value).map(|n| n as i64)
}

/// Text without control characters and without marks that reorder or hide other characters.
fn visible(raw: &str, max_bytes: usize) -> String {
    let kept: String = raw
        .chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .collect();
    ui::bounded(&kept, max_bytes)
}

/// One clean line from a string or a number; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => ui::clean_line(&visible(text, 1200), 300),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// Longer text that keeps its paragraphs. A cut is marked.
pub fn prose(value: &Value, max_chars: usize) -> String {
    clip(visible(value.as_str().unwrap_or_default(), max_chars.saturating_mul(4)).trim(), max_chars)
}

pub fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// The texts of a list, or the names of a list of objects, without repeats.
pub fn names(value: &Value) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for entry in list(value).iter().take(60) {
        let name = if entry.is_object() { show(&entry["name"]) } else { show(entry) };
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Names from a list, or the value itself when it is a single text.
pub fn joined(value: &Value) -> String {
    if value.is_array() { names(value).join(", ") } else { show(value) }
}

/// An identifier that is safe inside a URL path; empty for anything else.
pub fn id(value: &Value) -> String {
    let text = show(value);
    let safe = !text.is_empty() && text.len() <= 80 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    if safe { text } else { String::new() }
}

/// The address of a picture the app can load; empty when there is none.
pub fn picture(value: &Value) -> String {
    web::safe_link(value.as_str().unwrap_or_default())
        .filter(|link| link.starts_with("https://"))
        .map(|link| link.replace('(', "%28").replace(')', "%29"))
        .unwrap_or_default()
}

/// A picture as a markdown paragraph, or nothing.
pub fn figure(link: &str) -> String {
    if link.is_empty() { String::new() } else { format!("![]({link})\n\n") }
}

/// 419817 becomes "419,817".
pub fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::from(if number < 0 { "-" } else { "" });
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Replaces the HTML entities that occur in titles and reviews.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let decoded = end.and_then(|end| {
            let code = &rest[1..end];
            let number = match code.strip_prefix('#') {
                Some(digits) => match digits.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => digits.parse().ok(),
                }
                .and_then(char::from_u32),
                None => match code {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "rsquo" => Some('\''),
                    "nbsp" => Some(' '),
                    "hellip" => Some('…'),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    _ => None,
                },
            };
            number.map(|c| (c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---- Page loading ----

/// How long an answer is reused, so that going back does not load it again.
pub const RECENT: Duration = Duration::from_secs(600);

static CACHE: Mutex<BTreeMap<String, (Instant, Arc<Value>)>> = Mutex::new(BTreeMap::new());

/// Runs `load` unless it succeeded recently. Failures are never kept.
pub async fn cached(key: &str, fresh: bool, load: impl Future<Output = Result<Value, String>>) -> Result<Arc<Value>, String> {
    if !fresh {
        if let Ok(cache) = CACHE.lock() {
            if let Some((_, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < RECENT) {
                return Ok(data.clone());
            }
        }
    }
    let data = Arc::new(load.await?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key.to_owned(), (Instant::now(), data.clone()));
        while cache.len() > 40 {
            let oldest = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone());
            match oldest {
                Some(key) => cache.remove(&key),
                None => break,
            };
        }
    }
    Ok(data)
}

/// A cache key that keeps the answers for one account apart from those for another.
pub fn account_key(token: &str, url: &str) -> String {
    let mut account = DefaultHasher::new();
    token.hash(&mut account);
    format!("{:x} {url}", account.finish())
}

/// For services that take no credentials: a refusal means they do not want this client.
pub fn open_access(service: &str, reply: web::Reply) -> Result<web::Reply, String> {
    match reply.status {
        401 | 403 => Err(format!("{service} refused the request (HTTP {}). It may not let apps read this.", reply.status)),
        _ => reply.success(),
    }
}

pub async fn get(service: &str, url: &str, fresh: bool) -> Result<Arc<Value>, String> {
    cached(url, fresh, async { open_access(service, web::Request::get(url).send().await?)?.json() }).await
}

/// Several pages of one result. When a later page fails, the ones before it stay on screen.
pub struct Pages {
    pub pages: Vec<Arc<Value>>,
    pub more: bool,
    pub problem: Option<String>,
}

/// Loads up to `wanted` pages. `load` gets the page number, from 1, and the page before;
/// `more` says whether another page follows the given one.
pub async fn pages<F, Fut>(wanted: i64, load: F, more: impl Fn(&Value, i64) -> bool) -> Result<Pages, String>
where
    F: Fn(i64, Option<Arc<Value>>) -> Fut,
    Fut: Future<Output = Result<Arc<Value>, String>>,
{
    const MOST: i64 = 20;
    let first = load(1, None).await?;
    let mut out = Pages { more: more(&first, 1), pages: vec![first], problem: None };
    for page in 2..=wanted.clamp(1, MOST) {
        if !out.more {
            break;
        }
        match load(page, out.pages.last().cloned()).await {
            Ok(data) => {
                out.more = more(&data, page) && page < MOST;
                out.pages.push(data);
            }
            Err(reason) => {
                out.problem = Some(reason);
                break;
            }
        }
    }
    Ok(out)
}

impl Pages {
    /// All rows behind `key`, in order.
    pub fn rows(&self, key: &str) -> Vec<Value> {
        self.pages.iter().flat_map(|page| list(&page[key]).to_vec()).collect()
    }

    /// Puts paging into the view, and a notice when the last page could not be loaded.
    pub fn attach(&self, state: &mut Value, reply: &mut Value) {
        reply["root"]["props"]["pagination"] = json!({"hasMore": self.more});
        change_top(state, &json!({"pages": self.pages.len()}));
        if let Some(reason) = &self.problem {
            reply["effects"] = ui::toast("Could not load more", reason, false)["effects"].clone();
        }
    }
}

// ---- Screens ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it. A screen with a `q` key
// takes the search text.

pub enum Step {
    Show { fresh: bool },
    Verb(String, Value),
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

pub fn query(state: &Value) -> String {
    show(&top(state)["q"])
}

pub fn wanted(state: &Value) -> i64 {
    int(&top(state)["pages"]).unwrap_or(1)
}

pub fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut());
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change.iter().filter(|(key, _)| *key != "$") {
            screen[key.as_str()] = value.clone();
        }
    }
}

pub fn push(state: &mut Value, mut screen: Value) {
    if screen["q"].is_string() {
        screen["base"] = state["field"].clone();
    }
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 16) {
        nav.push(screen);
    }
}

/// The search field keeps its text when a new screen opens. What was typed for the screen
/// before is not part of the search on this one.
fn typed(base: &str, field: &str) -> String {
    if base.starts_with(field) {
        return String::new();
    }
    field.strip_prefix(base).unwrap_or(field).trim().to_owned()
}

/// Handles everything that is the same in all extensions. `root` is the first screen; its
/// `q` may already hold a query from the command's argument.
pub async fn step(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value, mut root: Value) -> Result<Step, String> {
    let show = |fresh| Ok(Step::Show { fresh });
    if op == "extension:run-command" || !state["nav"].is_array() {
        if ui::text(&root, "q").is_empty() && root["q"].is_string() {
            root["q"] = json!(ui::bounded(ui::text(payload, "searchText"), 1000));
        }
        *state = json!({"field": root["q"], "nav": [root]});
        return show(false);
    }
    match op {
        "extension:search-text-changed" => {
            // Waits for a pause in typing; a newer text cancels this call.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let field = ui::bounded(ui::text(payload, "searchText"), 1000);
            state["field"] = json!(field);
            let screen = top(state);
            if !screen["q"].is_string() {
                return Ok(Step::Done(sdk::unchanged()));
            }
            let text = typed(ui::text(&screen, "base"), &field);
            // With the filter "none" the text only narrows what is loaded, so that has to stay.
            let pages = if screen["filter"] == "none" { wanted(state) } else { 1 };
            change_top(state, &json!({"q": text, "pages": pages}));
            show(false)
        }
        "extension:load-more" => {
            let pages = wanted(state) + 1;
            change_top(state, &json!({"pages": pages}));
            show(false)
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(false) };
            match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
                "refresh" => show(true),
                "settings" => {
                    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
                    Ok(Step::Done(sdk::unchanged()))
                }
                "back" => {
                    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
                        nav.pop();
                    }
                    show(false)
                }
                "push" => {
                    push(state, data);
                    show(false)
                }
                "set" => {
                    change_top(state, &data);
                    if let (Some(key), Some(value)) = (data["$"].as_str(), chosen(payload)) {
                        change_top(state, &json!({key: value}));
                    }
                    show(false)
                }
                // A choice that stays for the next time: `{"key"}` from a menu, `{"key", "value"}` from an action.
                "keep" => {
                    let value = data.get("value").cloned().or_else(|| chosen(payload).map(Value::from));
                    if let Some(value) = value {
                        choose(ctx, ui::text(&data, "key"), value).await?;
                        change_top(state, &json!({"pages": 1}));
                    }
                    show(false)
                }
                _ => Ok(Step::Verb(verb, data)),
            }
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

/// What was picked in the menu next to the search field.
pub fn chosen(payload: &Value) -> Option<String> {
    Some(ui::bounded(payload["formValues"]["value"].as_str()?, 60))
}

/// A menu next to the search field. Its choice arrives as `verb`; see `chosen`.
pub fn menu(view: &mut ui::View, tooltip: &str, selected: &str, verb: &str, data: Value, options: &[(&str, &str)]) -> Value {
    let action = view.callback(verb, data);
    let rows = options
        .iter()
        .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": action}), rows)
}

/// Completes a screen: Back, and how it reacts to typing.
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value) -> Value {
    let nav = list(&state["nav"]);
    let deep = nav.len() > 1;
    let rows = root["type"] == "List" || root["type"] == "Grid";
    let takes_text = nav.last().is_some_and(|screen| screen["q"].is_string());
    if rows && (takes_text || deep) {
        // Left alone the app would hide the rows that do not contain the old search text.
        root["props"]["filtering"] = json!(false);
        root["props"]["__hasServerSearch"] = json!(true);
    }
    if rows && takes_text && !deep {
        root["props"]["searchText"] = nav[0]["q"].clone();
    }
    if deep {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A screen with one message and no rows.
pub fn notice(state: &mut Value, view: ui::View, title: &str, text: &str, actions: &[String], accessory: Option<Value>) -> Value {
    let mut props = json!({"actionIds": actions});
    if let Some(accessory) = accessory {
        props["searchBarAccessory"] = accessory;
    }
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root)
}

/// The answer when a screen could not be loaded.
pub fn failed(state: &mut Value, title: &str, reason: &str, page: &str) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if reason.contains("settings") {
        actions.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    if !page.is_empty() {
        actions.push(view.action("Open in Browser", "open", page));
    }
    notice(state, view, title, reason, &actions, None)
}

/// Asks for a key or token that is not set, or that the service rejected.
pub fn needs_key(state: &mut Value, title: &str, text: &str, page: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("Get One in the Browser", "open", page),
        view.action("Try Again", "refresh", Value::Null),
    ];
    notice(state, view, title, text, &actions, None)
}

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

// ---- Saved choices ----

const CHOICES: &str = "choices";

/// Small choices such as the layout. An unreadable file only means the defaults.
pub async fn choices(ctx: &ExtensionContext) -> Value {
    sdk::read_store(ctx, CHOICES).await.unwrap_or_else(|_| json!({}))
}

pub async fn choose(ctx: &ExtensionContext, key: &str, value: Value) -> CoreResult {
    let key = key.to_owned();
    sdk::update_store(ctx, CHOICES, move |store| {
        store[key] = value;
        Ok(())
    })
    .await
}

// ---- Rows ----

pub fn row(key: &str, title: &str, subtitle: &str, icon: &str, accessories: &[String], actions: &[String]) -> Value {
    let shown: Vec<Value> = accessories.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    let mut props = json!({"id": key, "title": title, "subtitle": subtitle, "accessories": shown, "actionIds": actions});
    if !icon.is_empty() {
        props["icon"] = json!(icon);
    }
    ui::node("List.Item", props, vec![])
}

/// A tile of a grid. Without a picture it shows `glyph`.
pub fn tile(key: &str, title: &str, subtitle: &str, image: &str, glyph: &str, actions: &[String]) -> Value {
    let content = if image.is_empty() { glyph } else { image };
    ui::node("Grid.Item", json!({"id": key, "title": title, "subtitle": subtitle, "content": content, "actionIds": actions}), vec![])
}

/// Label rows for a metadata panel; empty values are left out. `kind` is "Detail" or
/// "List.Item.Detail".
pub fn labels(kind: &str, pairs: &[(&str, String)]) -> Vec<Value> {
    pairs
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(title, text)| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
        .collect()
}

/// A row of tags, or nothing when there are none.
pub fn tags(kind: &str, title: &str, texts: &[String]) -> Option<Value> {
    let item = format!("{kind}.Metadata.TagList.Item");
    let items: Vec<Value> = texts.iter().take(30).map(|text| ui::node(&item, json!({"text": text}), vec![])).collect();
    (!items.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), items))
}

pub fn link_row(kind: &str, title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    let text = if text.is_empty() { target.as_str() } else { text };
    Some(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": text, "target": target}), vec![]))
}

/// What the panel beside a list row is called in the names of its nodes.
pub const ASIDE: &str = "List.Item.Detail";

/// Adds the panel beside a row, for a list with `isShowingDetail`.
pub fn aside(row: &mut Value, markdown: &str, metadata: Vec<Value>) {
    let mut panel = ui::node(ASIDE, json!({"markdown": markdown}), vec![]);
    if !metadata.is_empty() {
        panel["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), metadata);
    }
    row["children"] = json!([panel]);
}

/// A page of markdown with a metadata panel.
pub fn detail(markdown: &str, metadata: Vec<Value>, actions: &[String]) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    root
}

// ---- Pictures from the user's own server ----
//
// The app draws no pictures from plain http, and an address with a token in it would leak the
// token. So small ones are fetched here and handed over as data.

static PICTURES: Mutex<(usize, BTreeMap<String, String>)> = Mutex::new((0, BTreeMap::new()));
const PICTURE_STORE: usize = 24 * 1024 * 1024;
/// A view may hold 2 MB; the rest is for text.
const PICTURE_BUDGET: usize = 1_400_000;
const PICTURE_LIMIT: usize = 256 * 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A picture as a data address, if the bytes really are a picture of a kind the app draws.
fn inline(bytes: &[u8]) -> Option<String> {
    let mime = match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

/// Fetches the pictures that are not known yet, a few at a time and only for a few seconds. One
/// that fails or is late is simply not shown.
pub async fn fetch_pictures(jobs: Vec<(String, web::Request)>) {
    let missing: Vec<_> = {
        let store = lock(&PICTURES);
        jobs.into_iter().filter(|(key, _)| !store.1.contains_key(key)).collect()
    };
    let mut waiting = missing.into_iter();
    let mut running = tokio::task::JoinSet::new();
    let work = async {
        loop {
            while running.len() < 8 {
                let Some((key, request)) = waiting.next() else { break };
                running.spawn(async move {
                    let reply = request.limit(PICTURE_LIMIT).timeout(5).send().await;
                    if let Some(data) = reply.ok().filter(web::Reply::ok).and_then(|r| inline(&r.body)) {
                        remember_picture(key, data);
                    }
                });
            }
            if running.join_next().await.is_none() {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(6), work).await;
}

fn remember_picture(key: String, data: String) {
    let mut store = lock(&PICTURES);
    if store.0 + data.len() > PICTURE_STORE {
        *store = (0, BTreeMap::new());
    }
    store.0 += data.len();
    store.1.insert(key, data);
}

/// Hands out the pictures of one view until the view would become too large.
pub struct Gallery(usize);

impl Gallery {
    pub fn new() -> Self {
        Self(PICTURE_BUDGET)
    }

    /// The picture, or nothing when it is not known or does not fit any more.
    pub fn show(&mut self, key: &str) -> String {
        let data = lock(&PICTURES).1.get(key).filter(|data| data.len() <= self.0).cloned().unwrap_or_default();
        self.0 -= data.len();
        data
    }
}

// ---- The user's own server ----

/// Checks a server address from the settings and drops trailing slashes. Sub-paths stay.
pub fn base_address(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("Add the address of your server in the extension settings.".into());
    }
    let url = Url::parse(raw.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or("The server address in the settings must start with http:// or https://, for example http://192.168.1.20:4533.")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Remove the user name and password from the server address in the settings.".into());
    }
    Ok(url[..Position::AfterPath].trim_end_matches('/').to_owned())
}

/// A key that goes into a header or an address, or nothing when it is missing or cannot be one.
pub fn key(payload: &Value, name: &str) -> Option<String> {
    Some(preference(payload, name)).filter(|key| !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| (0x21..=0x7e).contains(&b)))
}

// ---- Reading HTML ----

/// The text between two markers, and what follows the second.
pub fn between<'a>(html: &'a str, start: &str, end: &str) -> Option<(&'a str, &'a str)> {
    let from = html.find(start)? + start.len();
    let to = from + html[from..].find(end)?;
    Some((&html[from..to], &html[to + end.len()..]))
}

/// The visible text of a piece of HTML, on one line.
pub fn plain(html: &str) -> String {
    ui::clean_line(&visible(&unescape(&without_tags(html, " ")), 8000), 8000)
}

/// The visible text of a piece of HTML with its paragraphs.
pub fn paragraphs(html: &str) -> String {
    let text = visible(&unescape(&without_tags(html, "\n")), 20_000);
    let lines: Vec<String> = text.lines().map(|line| ui::clean_line(line, 8000)).filter(|line| !line.is_empty()).collect();
    lines.join("\n\n")
}

fn without_tags(html: &str, gap: &str) -> String {
    let mut pieces = html.split('<');
    let mut out = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        let (tag, text) = piece.split_once('>').unwrap_or((piece, ""));
        let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or_default();
        if !matches!(name, "a" | "b" | "em" | "i" | "span" | "strong" | "u") {
            out.push_str(gap);
        }
        out.push_str(text);
    }
    out
}

// ---- Small things ----

/// Whether every typed word occurs in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let all = texts.join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

/// 125 minutes become "2h 5m".
pub fn runtime(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        _ if minutes <= 0 => String::new(),
        (0, rest) => format!("{rest}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, rest) => format!("{hours}h {rest}m"),
    }
}

/// "1 item", "2 items"
pub fn count(number: i64, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{} {one}s", thousands(number)) }
}

/// The year at the start of a date such as "2021-09-15".
pub fn year(date: &str) -> String {
    date.get(..4).filter(|y| y.bytes().all(|b| b.is_ascii_digit())).unwrap_or_default().to_owned()
}

/// "2021-09-15" or a longer time stamp becomes "Sep 15, 2021"; anything else is kept.
pub fn day(raw: &str) -> String {
    let date = raw.get(..10).and_then(|day| chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok());
    date.map_or_else(|| raw.to_owned(), |date| date.format("%b %-d, %Y").to_string())
}

/// The reply with a notice on top.
pub fn say(mut reply: Value, title: &str) -> Value {
    reply["effects"] = json!([{"kind": "toast", "style": "success", "title": title}]);
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_text_survive_odd_input() {
        assert_eq!(int(&json!("1,204")), Some(1204));
        assert_eq!(int(&json!("n/a")), None);
        assert_eq!(num(&json!("NaN")), None);
        assert_eq!(thousands(419_817), "419,817");
        assert_eq!(thousands(-1_000), "-1,000");
        assert_eq!(thousands(12), "12");
        assert_eq!(show(&json!("a\u{202e}b\nc")), "ab c");
        assert!(show(&json!("Кайрат ⚽ ".repeat(500))).len() <= 300);
        assert_eq!(clip("Привет, мир", 6), "Привет…");
        assert_eq!(names(&json!(["a", {"name": "b"}, "a", "", 5, null])), ["a", "b", "5"]);
    }

    #[test]
    fn unsafe_identifiers_and_pictures_are_dropped() {
        assert_eq!(id(&json!("tt123_x-1")), "tt123_x-1");
        for bad in [json!("../x"), json!("a?b"), json!(""), json!(null), json!("я")] {
            assert_eq!(id(&bad), "");
        }
        assert_eq!(picture(&json!("https://a.b/c(1).jpg")), "https://a.b/c%281%29.jpg");
        for bad in ["http://a.b/c.jpg", "file:///c:/x.png", "javascript:x", ""] {
            assert_eq!(picture(&json!(bad)), "");
        }
    }

    #[test]
    fn entities_are_replaced_once() {
        assert_eq!(unescape("Tom &amp; Jerry&#39;s &#x201C;x&quot; &nope; & &amp;lt;"), "Tom & Jerry's “x\" &nope; & &lt;");
        assert_eq!(unescape("🎬 &я; &"), "🎬 &я; &");
    }

    #[test]
    fn text_typed_for_the_screen_before_is_not_searched() {
        assert_eq!(typed("radiohead", "radiohead 2019"), "2019");
        assert_eq!(typed("radiohead", "radioh"), "");
        assert_eq!(typed("radiohead", "london"), "london");
        assert_eq!(typed("", "london"), "london");
    }

    #[tokio::test]
    async fn a_failing_later_page_keeps_the_first() {
        let load = |page: i64, _| async move {
            if page < 3 { Ok(Arc::new(json!({"rows": [page]}))) } else { Err("down".to_owned()) }
        };
        let result = pages(5, load, |_, _| true).await.unwrap();
        assert_eq!(result.rows("rows"), [json!(1), json!(2)]);
        assert_eq!((result.more, result.problem.as_deref()), (true, Some("down")));
        let load = |_, _| async { Err("down".to_owned()) };
        assert!(pages(1, load, |_, _| true).await.is_err());
    }

    #[test]
    fn addresses_keep_the_sub_path_and_lose_the_slash() {
        for (raw, want) in [
            ("https://a.example/", "https://a.example"),
            (" http://10.0.0.5:4533 ", "http://10.0.0.5:4533"),
            ("https://a.example/media//?x=1#y", "https://a.example/media"),
        ] {
            assert_eq!(base_address(raw).unwrap(), want);
        }
        for bad in ["", "a.example", "localhost:3000", "ftp://a.example", "https://u:p@a.example", "http://"] {
            assert!(base_address(bad).unwrap_err().contains("settings"), "{bad}");
        }
        let prefs = |value: &str| json!({"preferences": {"k": value}});
        assert_eq!(key(&prefs(" abc "), "k").as_deref(), Some("abc"));
        assert!(key(&prefs("a b"), "k").is_none() && key(&prefs("ключ"), "k").is_none() && key(&json!({}), "k").is_none());
    }

    #[test]
    fn a_view_gets_only_as_many_pictures_as_fit() {
        assert!(inline(b"<svg onload=x>").is_none() && inline(b"").is_none());
        let png = inline(&[0x89, b'P', b'N', b'G', 1]).unwrap();
        assert!(png.starts_with("data:image/png;base64,"));
        remember_picture("shared-test".into(), png.clone());
        let mut gallery = Gallery(png.len() + 1);
        assert_eq!(gallery.show("shared-test"), png);
        assert_eq!(gallery.show("shared-test"), "");
        assert_eq!(gallery.show("unknown"), "");
    }

    #[test]
    fn html_becomes_text() {
        assert_eq!(between("<a>x</a>y", "<a>", "</a>"), Some(("x", "y")));
        assert_eq!(between("<a>x", "<a>", "</a>"), None);
        assert_eq!(plain("<p>Tom <b>&amp;</b> Jerry</p><br>Кино 🎸<"), "Tom & Jerry Кино 🎸");
        assert_eq!(paragraphs("<p>One</p>\n<p>Two <i>x</i><br/>Three</p>"), "One\n\nTwo x\n\nThree");
    }

    #[test]
    fn small_texts_read_well() {
        assert_eq!([runtime(0), runtime(45), runtime(120), runtime(125)], ["", "45m", "2h", "2h 5m"]);
        assert_eq!([count(1, "vote"), count(1234, "vote")], ["1 vote", "1,234 votes"]);
        assert_eq!([year("2021-09-15"), year("n/a"), year("год"), year("")], ["2021", "", "", ""]);
        assert_eq!([day("2021-09-15T00:00:00Z"), day("soon"), day("скоро будет")], ["Sep 15, 2021", "soon", "скоро будет"]);
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
    }
}
