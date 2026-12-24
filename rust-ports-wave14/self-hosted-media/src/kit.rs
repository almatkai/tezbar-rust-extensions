//! What the ten extensions share: a stack of screens, forms, confirmations, rows, requests with
//! readable failures, and small pictures.
//!
//! A screen is a JSON object kept in the session state. `App::load` fetches into it, `App::draw`
//! turns it into a view without any I/O, so going back or changing a filter costs no request.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::{DateTime, Local, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::{Position, Url};

pub use ui::{text, View};

/// A problem the user can act on.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub title: String,
    pub message: String,
    /// The fix is in the extension settings.
    pub settings: bool,
    /// The HTTP status, or 0 when there was no answer.
    pub status: u16,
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
    pub fn titled(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self { title: title.into(), message: message.into(), settings: false, status: 0 }
    }

    pub fn setup(service: &str, message: impl Into<String>) -> Self {
        Self { settings: true, ..Self::titled(format!("Set Up {service}"), message) }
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
    /// Redraw with a success message. The screens below are out of date now.
    Said(String, String),
    /// Redraw with a success message; the screens below are still right.
    Told(String, String),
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
    /// Load this screen again whenever the command's refresh interval comes round.
    pub poll: bool,
}

impl Page {
    pub fn new(title: impl Into<String>, root: Value) -> Self {
        Self { title: title.into(), root, poll: false }
    }
}

pub trait App: Sync {
    fn home(&self, payload: &Value) -> Value;
    /// Fetches what `screen` shows. With `screen["appending"]` set, only the next page.
    fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> impl Future<Output = Result<(), Fault>> + Send;
    fn draw(&self, screen: &Value, view: &mut View) -> Page;
    /// The user goes back from `left`: carries over what the screen below should know.
    fn merge(&self, _left: &Value, _below: &mut Value) {}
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

fn fault_page(screen: &Value, view: &mut View) -> Page {
    let fault = &screen["fault"];
    let mut ids = vec![view.action("Refresh", "refresh", Value::Null)];
    ids.insert(usize::from(fault["settings"] != true), view.action("Open Settings", "settings", Value::Null));
    let empty = ui::empty("List.EmptyView", text(fault, "title"), text(fault, "message"), &ids);
    // The search field stays, so the user can also change the query.
    let props = if screen["server"] == true { server_search("") } else { json!({}) };
    Page::new(text(fault, "title"), list(vec![empty], props))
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
    // A screen that failed keeps trying if the working one would have been polled.
    state["polls"] = json!(page.poll || (screen["fault"].is_object() && screen["polled"] == true));
    if page.poll && screen["polled"] != true {
        let mut screen = screen;
        screen["polled"] = json!(true);
        put(state, screen);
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
                let left = stack.pop().unwrap_or_default();
                if let Some(below) = stack.last_mut() {
                    app.merge(&left, below);
                }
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
        After::Told(title, message) => with_toast(draw(app, state), &title, &message, true),
        After::Said(title, message) => {
            state["stale"] = json!(true);
            with_toast(draw(app, state), &title, &message, true)
        }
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
                "title": ui::clean_line(title, 200), "message": ui::clean_line(title, 200), "detail": ui::bounded(message, 1500),
                "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0, "type": "warning",
            }),
        )
        .await?;
    Ok(reply["response"].as_u64() == Some(1) && reply["status"] != "cancelled")
}

// ---------------------------------------------------------------- requests

/// Sends a request and turns every answer that is not 2xx into something a person can act on.
pub async fn call(request: web::Request, service: &str, secrets: &[&str]) -> Result<web::Reply, Fault> {
    const UNSURE: &str = "It may still have gone through; refresh and look before you try again.";
    let write = request.method != Method::GET;
    match request.send().await {
        Ok(reply) if reply.ok() => Ok(reply),
        Ok(reply) => {
            let mut fault = explain(&reply, service, secrets);
            if write && matches!(reply.status, 502 | 504) {
                fault.message = format!("{} {UNSURE}", fault.message);
            }
            Err(fault)
        }
        Err(message) => {
            let mut message = message.replace("The service", service).replace("the service", service);
            if write && !message.starts_with("Could not reach") {
                message = format!("{} {UNSURE}", end(&message));
            }
            Err(Fault::titled(format!("Could Not Reach {service}"), message))
        }
    }
}

pub async fn json(request: web::Request, service: &str, secrets: &[&str]) -> Result<Value, Fault> {
    let reply = call(request, service, secrets).await?;
    reply.json().map_err(|_| unreadable(service))
}

pub fn unreadable(service: &str) -> Fault {
    Fault { settings: true, ..Fault::titled(format!("Unexpected Answer from {service}"), "The answer could not be read. Check that the server address in the settings is right.") }
}

/// `value[key]` as a list, or a fault when the server answered with something else.
pub fn listed(value: &Value, key: &str, service: &str) -> Result<Vec<Value>, Fault> {
    let list = if key.is_empty() { value } else { &value[key] };
    list.as_array().cloned().ok_or_else(|| unreadable(service))
}

fn end(message: &str) -> String {
    let message = message.trim();
    if message.ends_with(['.', '!', '?', '\u{2026}']) { message.into() } else { format!("{message}.") }
}

pub fn explain(reply: &web::Reply, service: &str, secrets: &[&str]) -> Fault {
    let reason = server_message(reply, secrets).map(|r| format!(" The server said: {}", end(&r))).unwrap_or_default();
    let (title, message, settings) = match reply.status {
        300..=399 => (
            format!("{service} Moved the Request"),
            "The server sent this request somewhere else. Check the address in the settings; it may need https://.".into(),
            true,
        ),
        401 => (format!("{service} Did Not Accept the Sign-In"), format!("Check your sign-in details in the settings.{reason}"), true),
        403 => (format!("{service} Refused This"), format!("Your account or key may not be allowed to do it.{reason}"), true),
        404 => (
            "Not Found".into(),
            format!("{service} does not know this. It may have been deleted, or the server address is wrong.{reason}"),
            true,
        ),
        429 => {
            let wait = reply.header("retry-after").and_then(|s| s.trim().parse::<u32>().ok());
            let wait = wait.map_or("in a moment".into(), |seconds| format!("in {seconds} s"));
            (format!("{service} Is Limiting Requests"), format!("Try again {wait}."), false)
        }
        status @ 500..=599 => (format!("{service} Is Having Problems"), format!("The server answered with HTTP {status}. Try again later.{reason}"), false),
        status => (format!("{service} Did Not Accept This"), format!("The server answered with HTTP {status}.{reason}"), false),
    };
    Fault { settings, status: reply.status, ..Fault::titled(title, message) }
}

/// The reason inside an error body, shortened and with the user's secrets blanked out.
fn server_message(reply: &web::Reply, secrets: &[&str]) -> Option<String> {
    let raw = match reply.json() {
        Ok(value) => find_message(&value, 0)?,
        Err(_) => reply.text(),
    };
    let mut line = ui::clean_line(&raw, 2000);
    if line.starts_with('<') {
        return None;
    }
    for secret in secrets.iter().filter(|s| s.len() > 3) {
        line = line.replace(secret, "***");
    }
    Some(clip(&line, 200)).filter(|line| !line.is_empty())
}

fn find_message(value: &Value, depth: u8) -> Option<String> {
    if depth > 5 {
        return None;
    }
    match value {
        Value::String(text) => Some(text.clone()).filter(|t| !t.trim().is_empty()),
        Value::Array(list) => {
            let all: Vec<String> = list.iter().take(5).filter_map(|v| find_message(v, depth + 1)).collect();
            (!all.is_empty()).then(|| all.join("; "))
        }
        Value::Object(map) => {
            const KNOWN: [&str; 8] = ["details", "message", "detail", "error_msg", "error", "errors", "fields", "msg"];
            let known = KNOWN.iter().filter_map(|key| map.get(*key)).find_map(|v| find_message(v, depth + 1));
            // Validation errors: {"name": ["This field is required."]}
            known.or_else(|| {
                map.iter().filter(|(_, v)| v.is_array()).find_map(|(key, v)| Some(format!("{key}: {}", find_message(v, depth + 1)?)))
            })
        }
        _ => None,
    }
}

/// Checks a server address from the settings and drops trailing slashes. Sub-paths stay.
pub fn base_address(raw: &str, service: &str) -> Result<String, Fault> {
    if raw.trim().is_empty() {
        return Err(Fault::setup(service, "Add the address of your server in the extension settings."));
    }
    let url = Url::parse(raw.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or_else(|| Fault::setup(service, "The server address must start with http:// or https://, for example https://media.example.com."))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Fault::setup(service, "Remove the user name and password from the server address."));
    }
    Ok(url[..Position::AfterPath].trim_end_matches('/').to_owned())
}

/// A key that goes into a header, or a sentence that says what is missing.
pub fn credential(payload: &Value, key: &str, label: &str, service: &str) -> Result<String, Fault> {
    let value = text(&payload["preferences"], key).trim();
    if value.is_empty() {
        return Err(Fault::setup(service, format!("Add your {label} in the extension settings.")));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(Fault::setup(service, format!("The {label} contains spaces or characters that cannot be part of it. Paste it again in the extension settings.")));
    }
    Ok(value.to_owned())
}

/// A user name or password, which may contain any character.
pub fn required(payload: &Value, key: &str, label: &str, service: &str) -> Result<String, Fault> {
    let value = text(&payload["preferences"], key);
    if value.trim().is_empty() {
        return Err(Fault::setup(service, format!("Add your {label} in the extension settings.")));
    }
    Ok(value.to_owned())
}

/// A part of a path or a query value.
pub fn part(raw: &str) -> String {
    sdk::encode_component(raw)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sign-in tokens. They live in this process only and are never written anywhere.
pub struct Tokens(Mutex<Vec<([String; 3], String)>>);

impl Tokens {
    pub const fn new() -> Self {
        Self(Mutex::new(vec![]))
    }

    fn key(account: [&str; 3]) -> [String; 3] {
        account.map(str::to_owned)
    }

    /// The token of `[server, user, password]`.
    pub fn get(&self, account: [&str; 3]) -> Option<String> {
        let key = Self::key(account);
        lock(&self.0).iter().find(|(known, _)| *known == key).map(|(_, token)| token.clone())
    }

    pub fn put(&self, account: [&str; 3], token: Option<String>) {
        let key = Self::key(account);
        let mut all = lock(&self.0);
        all.retain(|(known, _)| *known != key);
        all.extend(token.map(|token| (key, token)));
    }
}

/// Sends reads a few at a time and answers in the order given. One that fails is `None`.
pub async fn gather(requests: Vec<web::Request>) -> Vec<Option<Value>> {
    let mut answers = vec![None; requests.len()];
    let mut waiting = requests.into_iter().enumerate();
    let mut running = tokio::task::JoinSet::new();
    loop {
        while running.len() < 8 {
            let Some((index, request)) = waiting.next() else { break };
            running.spawn(async move { (index, request.json().await.ok()) });
        }
        match running.join_next().await {
            Some(Ok((index, answer))) => answers[index] = answer,
            Some(Err(_)) => {}
            None => return answers,
        }
    }
}

// ---------------------------------------------------------------- pictures

/// Pictures by key. The app draws no pictures from plain http and an address with a key in it
/// would leak the key, so this extension fetches small ones and hands them over as data.
static PICTURES: Mutex<(usize, Option<HashMap<String, String>>)> = Mutex::new((0, None));
const PICTURE_STORE: usize = 24 * 1024 * 1024;
/// A view may hold 2 MB; the rest is for text.
const PICTURE_BUDGET: usize = 1_500_000;
const PICTURE_LIMIT: usize = 256 * 1024;

/// A picture as a data address, if the bytes really are a picture of a kind the app draws.
pub fn picture(bytes: &[u8]) -> Option<String> {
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
        jobs.into_iter().filter(|(key, _)| store.1.as_ref().is_none_or(|known| !known.contains_key(key))).collect()
    };
    let mut waiting = missing.into_iter();
    let mut running = tokio::task::JoinSet::new();
    let work = async {
        loop {
            while running.len() < 8 {
                let Some((key, request)) = waiting.next() else { break };
                running.spawn(async move {
                    let reply = request.limit(PICTURE_LIMIT).timeout(6).send().await;
                    if let Some(data) = reply.ok().filter(web::Reply::ok).and_then(|r| picture(&r.body)) {
                        remember_picture(key, data);
                    }
                });
            }
            if running.join_next().await.is_none() {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(8), work).await;
}

fn remember_picture(key: String, data: String) {
    let mut store = lock(&PICTURES);
    if store.0 + data.len() > PICTURE_STORE {
        *store = (0, None);
    }
    store.0 += data.len();
    store.1.get_or_insert_default().insert(key, data);
}

/// Hands out the pictures of one view until the view would become too large.
pub struct Gallery(usize);

impl Gallery {
    pub fn new() -> Self {
        Self(PICTURE_BUDGET)
    }

    pub fn show(&mut self, key: &str, instead: &str) -> Value {
        let store = lock(&PICTURES);
        match store.1.as_ref().and_then(|known| known.get(key)).filter(|data| data.len() <= self.0) {
            Some(data) => {
                self.0 -= data.len();
                json!({"source": data})
            }
            None => icon(instead, "SecondaryText"),
        }
    }
}

// ---------------------------------------------------------------- files

/// The folder from the settings, or the user's Downloads.
pub fn save_folder(raw: &str) -> Result<PathBuf, Fault> {
    let raw = raw.trim();
    let folder = if raw.is_empty() {
        dirs::download_dir()
    } else if let Some(rest) = raw.strip_prefix('~') {
        dirs::home_dir().map(|home| home.join(rest.trim_start_matches(['/', '\\'])))
    } else {
        Some(PathBuf::from(raw))
    };
    folder.filter(|f| f.is_absolute()).ok_or_else(|| Fault::setup("the Download Folder", "Choose a folder with its full path in the extension settings."))
}

/// Turns any name, also a hostile one from the network, into one plain file name.
pub fn file_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).find(|part| !part.trim().is_empty()).unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    let (stem, extension) = split_name(clean);
    let mut stem = ui::bounded(stem, 150);
    let device = stem.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit());
    if numbered || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        stem.insert(0, '_');
    }
    if stem.chars().all(|c| c == '.') {
        stem = "file".into();
    }
    let extension = ui::bounded(extension, 30);
    if extension.is_empty() { stem } else { format!("{stem}.{extension}") }
}

fn split_name(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, extension),
        _ => (name, ""),
    }
}

/// Writes a file under the first free name. An existing file is never replaced.
pub fn save_file(folder: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    let failed = |_| "The file could not be saved. Check the folder and the free space.".to_owned();
    std::fs::create_dir_all(folder).map_err(failed)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
    temp.write_all(bytes).map_err(failed)?;
    let (stem, extension) = split_name(name);
    let dot = if extension.is_empty() { "" } else { "." };
    for attempt in 0..1000 {
        let suffix = if attempt == 0 { String::new() } else { format!(" ({attempt})") };
        let target = folder.join(format!("{stem}{suffix}{dot}{extension}"));
        match temp.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.file,
            Err(error) => return Err(failed(error.error)),
        }
    }
    Err("There are too many files with that name in the folder.".into())
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work stopped unexpectedly.")?
}

// ---------------------------------------------------------------- text and rows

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

/// At most `max` characters, with an ellipsis when something was cut.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}\u{2026}", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// "1 item", "2 items"
pub fn count(number: u64, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{number} {one}s") }
}

/// A clock time in the user's zone from seconds since 1970.
pub fn from_unix(seconds: i64) -> String {
    DateTime::from_timestamp(seconds, 0).map_or_else(String::new, |t| t.with_timezone(&Local).format("%b %-d, %Y %H:%M").to_string())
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

pub fn note(text: impl Into<String>) -> Value {
    json!({"text": text.into()})
}

pub fn tag(text: impl Into<String>, color: &str) -> Value {
    json!({"tag": {"value": text.into(), "color": color}})
}

pub fn icon(name: &str, tint: &str) -> Value {
    json!({"source": format!("raycast-{name}"), "tintColor": tint})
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

pub fn tile(id: &str, title: &str, subtitle: &str, content: Value, actions: Vec<String>) -> Value {
    let title = ui::clean_line(title, 300);
    let title = if title.is_empty() { "Untitled".into() } else { title };
    let props = json!({"id": id, "title": title, "subtitle": ui::clean_line(subtitle, 300), "content": content, "actionIds": actions});
    ui::node("Grid.Item", props, vec![])
}

pub fn button(view: &mut View, title: &str, verb: &str, data: impl Into<Value>, shortcut: &str) -> String {
    let id = view.action(title, verb, data);
    if !shortcut.is_empty() {
        key(view, shortcut);
    }
    id
}

/// Props of a List or Grid whose search is answered by `App::load`.
pub fn server_search(placeholder: &str) -> Value {
    let mut props = json!({"__hasServerSearch": true, "filtering": false});
    if !placeholder.is_empty() {
        props["searchBarPlaceholder"] = json!(placeholder);
    }
    props
}

/// A list with paging, a filter and a text for the case that there is nothing in it.
pub fn paged(mut root: Value, screen: &Value) -> Value {
    if screen["more"] != Value::Null && screen["more"] != false {
        root["props"]["pagination"] = json!({"hasMore": true});
    }
    root
}

pub fn nothing(title: &str, message: &str, actions: &[String]) -> Value {
    ui::empty("List.EmptyView", title, message, actions)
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

fn is_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    ["secret", "password", "token"].iter().any(|word| name.contains(word))
}

/// The values of a form as trimmed text.
pub fn given(payload: &Value, field: &str) -> String {
    text(&payload["formValues"], field).trim().to_owned()
}

/// Selected names of a tag picker.
pub fn picked(payload: &Value, field: &str) -> Vec<String> {
    match &payload["formValues"][field] {
        Value::Array(list) => list.iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        Value::String(one) if !one.is_empty() => vec![one.clone()],
        _ => vec![],
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16, body: &str) -> web::Reply {
        web::Reply { status, headers: Default::default(), body: body.into() }
    }

    #[test]
    fn addresses_keep_the_sub_path_and_lose_the_slash() {
        for (raw, want) in [
            ("https://a.example/", "https://a.example"),
            (" http://10.0.0.5:3000 ", "http://10.0.0.5:3000"),
            ("https://a.example/media//?x=1#y", "https://a.example/media"),
            ("http://[::1]:5230/sub/", "http://[::1]:5230/sub"),
        ] {
            assert_eq!(base_address(raw, "X").unwrap(), want);
        }
        for bad in ["", "a.example", "localhost:3000", "ftp://a.example", "https://u:p@a.example", "http://"] {
            assert!(base_address(bad, "X").unwrap_err().settings, "{bad}");
        }
    }

    #[test]
    fn server_reasons_are_found_and_secrets_removed() {
        let said = |status, body: &str| explain(&reply(status, body), "X", &["sk-secret"]).message;
        assert_eq!(said(400, r#"{"error":{"message":"Bad key sk-secret"}}"#), "The server answered with HTTP 400. The server said: Bad key ***.");
        assert!(said(400, r#"{"name":["This is required."]}"#).ends_with("The server said: name: This is required."));
        assert!(said(400, r#"{"error":{"message":"Invalid","details":[{"path":"a","message":"Too short"},{"message":"Too long"}]}}"#).ends_with("Too short; Too long."));
        assert!(!said(500, "<html>x</html>").contains("html"));
        assert!(!said(400, "{}").contains("said"));
        assert!(said(404, &"\u{436}".repeat(5000)).chars().count() < 400);
        assert!(explain(&reply(302, ""), "X", &[]).message.contains("https://"));
        assert!(explain(&reply(401, ""), "X", &[]).settings);
    }

    #[test]
    fn tokens_belong_to_one_account() {
        let tokens = Tokens::new();
        tokens.put(["a", "u", "p"], Some("t".into()));
        assert_eq!(tokens.get(["a", "u", "p"]).as_deref(), Some("t"));
        assert_eq!(tokens.get(["a", "u", "other"]), None);
        tokens.put(["a", "u", "p"], None);
        assert_eq!(tokens.get(["a", "u", "p"]), None);
    }

    #[test]
    fn a_view_gets_only_as_many_pictures_as_fit() {
        assert!(picture(b"<svg onload=x>").is_none() && picture(b"").is_none());
        let png = picture(&[0x89, b'P', b'N', b'G', 1]).unwrap();
        assert!(png.starts_with("data:image/png;base64,"));
        remember_picture("kit-test".into(), png.clone());
        let mut gallery = Gallery(png.len() + 1);
        assert_eq!(gallery.show("kit-test", "image")["source"], png);
        assert_eq!(gallery.show("kit-test", "image")["source"], "raycast-image");
        assert_eq!(gallery.show("unknown", "image")["source"], "raycast-image");
    }

    #[test]
    fn hostile_names_become_plain_file_names() {
        for (raw, expected) in [
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\x\\a.txt", "a.txt"),
            ("..", "file"),
            ("", "file"),
            ("con.jpg", "_con.jpg"),
            ("a:b?.png", "a_b_.png"),
            ("\u{444}\u{43e}\u{442}\u{43e} \u{1F600}.jpg", "\u{444}\u{43e}\u{442}\u{43e} \u{1F600}.jpg"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"),
        ] {
            assert_eq!(file_name(raw), expected, "{raw}");
        }
        assert!(file_name(&"\u{436}".repeat(9000)).len() <= 200);
    }

    #[test]
    fn a_saved_file_never_replaces_another() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("new");
        assert_eq!(save_file(&folder, "a.txt", b"1").unwrap(), folder.join("a.txt"));
        assert_eq!(save_file(&folder, "a.txt", b"2").unwrap(), folder.join("a (1).txt"));
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"1");
    }

    #[test]
    fn sizes_and_counts_read_well() {
        assert_eq!(size(0.0), "0 B");
        assert_eq!(size(1536.0), "1.5 KB");
        assert_eq!(size(f64::NAN), "0 B");
        assert_eq!((count(1, "item"), count(0, "item")), ("1 item".into(), "0 items".into()));
        assert_eq!(clip("\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}", 3), "\u{43f}\u{440}\u{438}\u{2026}");
        assert_eq!(from_unix(i64::MAX), "");
        assert_eq!(stamp("soon"), "");
    }

    #[test]
    fn a_failed_form_keeps_input_but_no_secret() {
        let mut screen = json!({});
        let typed = json!({"formValues": {"url": "x", "newPassword": "s3cret"}});
        let fault = invalid(&mut screen, &typed, &[("url", "Bad".into())]);
        assert_eq!(fault.message, "Bad");
        assert!(!screen.to_string().contains("s3cret"));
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
