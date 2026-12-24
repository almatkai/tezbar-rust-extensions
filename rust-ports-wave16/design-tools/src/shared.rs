//! What the lane shares: cached catalogs and files, SVG preparation, a stack of screens with the
//! actions that mean the same everywhere, paging, numbers and small saved lists.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

/// After a failed update the saved copy is used this long before the next attempt.
const RETRY: i64 = 5 * 60;
/// Typing a word should start one search, not one per letter.
const TYPING_PAUSE: Duration = Duration::from_millis(200);
/// How long a screen waits for pictures. Those that are late are left out.
const PICTURE_WAIT: Duration = Duration::from_secs(4);
const FILE_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const SVG_LIMIT: usize = 1024 * 1024;
/// Pictures in one view; the app limits a view's size.
const PICTURE_BYTES: usize = 1_300_000;
/// Longer edge of an icon. The app draws an SVG at the size written in the file.
pub const ICON: f64 = 144.0;
const PAGE: usize = 60;
const SPAN: usize = 420;

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn strings(value: &Value) -> Vec<&str> {
    list(value).iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every word of the query occurs somewhere in the text. The text must be lower case.
pub fn has_words(text: &str, query: &str) -> bool {
    query.split_whitespace().all(|word| text.contains(&word.to_lowercase()))
}

/// 0 for the name itself, 1 for a name that starts with the query, 2 for the rest.
pub fn closeness(name: &str, query: &str) -> u8 {
    let (name, query) = (name.to_lowercase(), query.trim().to_lowercase());
    if name == query {
        0
    } else if name.starts_with(&query) {
        1
    } else {
        2
    }
}

// ---------------------------------------------------------------- Catalogs

struct Slot {
    checked: i64,
    failed: Option<(i64, String)>,
    data: Arc<Value>,
}

pub struct Loaded {
    pub data: Arc<Value>,
    /// Why this is an older copy, when an update failed.
    pub stale: Option<String>,
}

/// One downloaded catalog: in memory, and in the extension's data folder.
pub struct Catalog {
    name: &'static str,
    slot: Mutex<Option<Slot>>,
}

impl Catalog {
    pub const fn new(name: &'static str) -> Self {
        Self { name, slot: Mutex::new(None) }
    }

    fn current(&self, now: i64, max_age: i64) -> Option<Loaded> {
        let slot = lock(&self.slot);
        let slot = slot.as_ref()?;
        if (0..max_age).contains(&(now - slot.checked)) {
            return Some(Loaded { data: slot.data.clone(), stale: None });
        }
        let (at, reason) = slot.failed.as_ref()?;
        (0..RETRY).contains(&(now - at)).then(|| Loaded { data: slot.data.clone(), stale: Some(reason.clone()) })
    }

    /// `fetch` runs only when the saved copy is older than `hours`, or `force` is set.
    pub async fn load(
        &self,
        ctx: &ExtensionContext,
        hours: i64,
        force: bool,
        fetch: impl Future<Output = Result<Value, String>>,
    ) -> Result<Loaded, String> {
        let (now, max_age) = (Utc::now().timestamp(), hours.saturating_mul(3600));
        if lock(&self.slot).is_none() {
            // A damaged or missing cache only means a new download.
            if let Ok(mut stored) = sdk::read_store(ctx, self.name).await {
                if !stored["value"].is_null() {
                    let checked = stored["checked"].as_i64().unwrap_or_default();
                    let data = Arc::new(stored["value"].take());
                    *lock(&self.slot) = Some(Slot { checked, failed: None, data });
                }
            } else {
                let _ = tokio::fs::remove_file(ctx.paths.data_dir.join(self.name).join("storage.json")).await;
            }
        }
        if !force {
            if let Some(loaded) = self.current(now, max_age) {
                return Ok(loaded);
            }
        }
        match fetch.await {
            Ok(value) => {
                let data = Arc::new(value);
                *lock(&self.slot) = Some(Slot { checked: now, failed: None, data: data.clone() });
                let entry = json!({"checked": now, "value": &*data});
                // Without a saved copy the next start downloads again; that is not an error now.
                let _ = sdk::update_store(ctx, self.name, move |store| {
                    *store = entry;
                    Ok(())
                })
                .await;
                Ok(Loaded { data, stale: None })
            }
            Err(reason) => {
                let mut slot = lock(&self.slot);
                let slot = slot.as_mut().ok_or_else(|| reason.clone())?;
                slot.failed = Some((now, reason.clone()));
                Ok(Loaded { data: slot.data.clone(), stale: Some(reason) })
            }
        }
    }
}

/// A choice the user made inside a command.
pub async fn recall(ctx: &ExtensionContext, key: &str) -> String {
    let store = sdk::read_store(ctx, "choices").await.unwrap_or_default();
    ui::text(&store, key).to_owned()
}

pub async fn remember(ctx: &ExtensionContext, key: &str, value: &str) {
    let (key, value) = (key.to_owned(), value.to_owned());
    // Losing a remembered choice only means picking it again.
    let _ = sdk::update_store(ctx, "choices", move |store| {
        store[key] = json!(value);
        Ok(())
    })
    .await;
}

// ---------------------------------------------------------------- Files kept for later

#[derive(Clone)]
pub struct Want {
    key: String,
    url: String,
}

impl Want {
    /// `key` names the saved copy. Characters that could leave the folder are replaced.
    pub fn new(key: &str, url: impl Into<String>) -> Self {
        let key = key.chars().take(150).map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { '.' });
        Self { key: format!("f-{}", key.collect::<String>()), url: url.into() }
    }
}

type Bytes = Arc<Vec<u8>>;
type Good = fn(&[u8]) -> bool;

static FILES: Mutex<Option<HashMap<String, Bytes>>> = Mutex::new(None);
/// Files that could not be loaded. They are not asked for again until Refresh.
static MISSING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn known(key: &str) -> Option<Bytes> {
    lock(&FILES).as_ref()?.get(key).cloned()
}

fn keep(key: &str, bytes: Bytes) {
    let mut files = lock(&FILES);
    let files = files.get_or_insert_default();
    if files.len() > 1500 {
        files.clear();
    }
    files.insert(key.into(), bytes);
}

fn read_saved(folder: &Path, key: &str, good: Good) -> Option<Vec<u8>> {
    let path = folder.join(key);
    let age = SystemTime::now().duration_since(std::fs::metadata(&path).ok()?.modified().ok()?).unwrap_or_default();
    std::fs::read(path).ok().filter(|bytes| age < FILE_AGE && good(bytes))
}

fn write_saved(folder: &Path, key: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    std::io::Write::write_all(&mut temp, bytes)?;
    temp.persist(folder.join(key)).map(drop).map_err(|e| e.error)
}

async fn obtain(folder: PathBuf, want: Want, good: Good) -> Result<(String, Bytes), String> {
    if let Some(bytes) = known(&want.key) {
        return Ok((want.key, bytes));
    }
    let (place, key) = (folder.clone(), want.key.clone());
    let saved = tokio::task::spawn_blocking(move || read_saved(&place, &key, good)).await.ok().flatten();
    let bytes = match saved {
        Some(bytes) => Arc::new(bytes),
        None => {
            let reply = web::Request::get(&want.url).limit(SVG_LIMIT).send().await?;
            if reply.status == 404 || reply.ok() && !good(&reply.body) {
                lock(&MISSING).get_or_insert_default().insert(want.key.clone());
            }
            let reply = reply.success()?;
            if !good(&reply.body) {
                return Err("The downloaded file is not in the expected format".into());
            }
            let (bytes, key) = (Arc::new(reply.body), want.key.clone());
            let copy = bytes.clone();
            // The copy in memory is enough for now.
            let _ = tokio::task::spawn_blocking(move || write_saved(&folder, &key, &copy)).await;
            bytes
        }
    };
    keep(&want.key, bytes.clone());
    Ok((want.key, bytes))
}

fn folder(ctx: &ExtensionContext) -> PathBuf {
    ctx.paths.data_dir.join("files")
}

async fn file(ctx: &ExtensionContext, want: &Want, good: Good) -> Result<Bytes, String> {
    obtain(folder(ctx), want.clone(), good).await.map(|(_, bytes)| bytes)
}

/// The files for one screen, by the position of each request.
async fn files(ctx: &ExtensionContext, wants: &[Want], good: Good) -> Vec<Option<Bytes>> {
    let folder = folder(ctx);
    let missing = lock(&MISSING).clone().unwrap_or_default();
    let mut waiting = wants.iter().filter(|want| !missing.contains(&want.key) && known(&want.key).is_none()).cloned();
    let mut running = tokio::task::JoinSet::new();
    for want in waiting.by_ref().take(16) {
        running.spawn(obtain(folder.clone(), want, good));
    }
    let _ = tokio::time::timeout(PICTURE_WAIT, async {
        while running.join_next().await.is_some() {
            if let Some(want) = waiting.next() {
                running.spawn(obtain(folder.clone(), want, good));
            }
        }
    })
    .await;
    wants.iter().map(|want| known(&want.key)).collect()
}

pub fn is_svg(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| text.contains("<svg") && text.trim_end().ends_with("</svg>"))
}

pub async fn svg(ctx: &ExtensionContext, want: &Want) -> Result<String, String> {
    file(ctx, want, is_svg).await.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn svgs(ctx: &ExtensionContext, wants: &[Want]) -> Vec<Option<String>> {
    let found = files(ctx, wants, is_svg).await;
    found.into_iter().map(|bytes| Some(String::from_utf8_lossy(&bytes?).into_owned())).collect()
}

// ---------------------------------------------------------------- SVG

/// Where the attributes of the outer element begin and end.
fn outer(svg: &str) -> Option<(usize, usize)> {
    let start = svg.find("<svg")? + 4;
    let mut quote = None;
    for (at, c) in svg[start..].char_indices() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some((start, start + at)),
            None => {}
        }
    }
    None
}

/// `name="value"` pairs of an opening tag.
fn attributes(mut text: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    while let Some((name, rest)) = text.split_once('=') {
        let rest = rest.trim_start();
        let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
        let Some((value, after)) = rest[1..].split_once(quote) else { break };
        found.push((name.split_whitespace().last().unwrap_or_default(), value));
        text = after;
    }
    found
}

fn number(text: &str) -> Option<f64> {
    text.trim().trim_end_matches("px").parse().ok().filter(|n: &f64| n.is_finite())
}

/// The same drawing, `side` units along its longer edge, so that small icons do not look blurred.
fn sized(svg: &str, side: f64) -> String {
    let Some((start, end)) = outer(svg) else { return svg.into() };
    let all = attributes(&svg[start..end]);
    let find = |name: &str| all.iter().find(|(key, _)| *key == name).map(|(_, value)| *value);
    let bounds: Vec<f64> = find("viewBox")
        .map(|v| v.split([' ', ',']).filter_map(number).collect())
        .filter(|v: &Vec<f64>| v.len() == 4)
        .or_else(|| Some(vec![0.0, 0.0, number(find("width")?)?, number(find("height")?)?]))
        .filter(|v| v[2] > 0.0 && v[3] > 0.0)
        .unwrap_or_else(|| vec![0.0, 0.0, 24.0, 24.0]);
    let scale = side / bounds[2].max(bounds[3]);
    let size = |length: f64| (length * scale).round().max(1.0);
    let mut out = format!(
        "<svg width=\"{}\" height=\"{}\" viewBox=\"{} {} {} {}\"",
        size(bounds[2]),
        size(bounds[3]),
        bounds[0],
        bounds[1],
        bounds[2],
        bounds[3]
    );
    for (name, value) in &all {
        let layout = matches!(*name, "width" | "height" | "viewBox" | "class" | "id" | "role")
            || (*name == "style" && !value.contains("fill") && !value.contains("stroke"));
        if !layout {
            out += &format!(" {name}=\"{}\"", value.replace('"', "'"));
        }
    }
    if find("xmlns").is_none() {
        out += " xmlns=\"http://www.w3.org/2000/svg\"";
    }
    out + &svg[end..]
}

/// Drawings with these parts are refused by the app's renderer.
fn drawable(svg: &str) -> bool {
    !["<filter", "<pattern", "<marker", "<image", "<foreignObject", "href=\"http", "url(http"]
        .iter()
        .any(|part| svg.contains(part))
}

pub fn data_uri(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

/// A drawing as an image. Parts in the text colour follow the theme.
pub fn picture(svg: &str) -> Option<Value> {
    if !drawable(svg) {
        return None;
    }
    let coloured = |colour: &str| data_uri(&sized(svg, ICON).replace("currentColor", colour));
    let (light, dark) = (coloured("#1c1c1e"), coloured("#ececf0"));
    Some(if light == dark { json!({"source": light}) } else { json!({"source": {"light": light, "dark": dark}}) })
}

/// A drawing in one colour.
pub fn tinted(svg: &str, colour: &str) -> Option<Value> {
    let (start, end) = outer(svg)?;
    let plain = attributes(&svg[start..end]).iter().all(|(name, _)| *name != "fill");
    let fill = if plain { format!(" fill=\"{colour}\"") } else { String::new() };
    picture(&format!("{}{fill}{}", &svg[..start], &svg[start..]).replace("currentColor", colour))
}

/// Stands in for a picture that could not be loaded. The app draws no text inside an SVG.
pub fn blank() -> Value {
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"144\" height=\"144\" viewBox=\"0 0 144 144\">\
               <rect x=\"14\" y=\"14\" width=\"116\" height=\"116\" rx=\"24\" fill=\"none\" stroke=\"#8e8e93\" \
               stroke-width=\"6\" stroke-dasharray=\"14 10\"/></svg>";
    json!({"source": data_uri(svg)})
}

/// Keeps the pictures of one view below the size limit.
pub struct Budget(usize);

impl Budget {
    pub fn new() -> Self {
        Self(PICTURE_BYTES)
    }

    pub fn take(&mut self, picture: Option<Value>) -> Option<Value> {
        let picture = picture?;
        self.0 = self.0.checked_sub(picture.to_string().len())?;
        Some(picture)
    }
}

pub fn tile(id: &str, title: &str, subtitle: &str, picture: Value, action_ids: Vec<String>) -> Value {
    let props = json!({
        "id": id,
        "title": title,
        "subtitle": subtitle,
        "content": {"value": picture, "tooltip": title},
        "actionIds": action_ids,
    });
    ui::node("Grid.Item", props, vec![])
}

pub fn shelf(title: &str, tiles: Vec<Value>) -> Value {
    ui::node("Grid.Section", json!({"title": title}), tiles)
}

// ---------------------------------------------------------------- Screens

/// The screen in front. Screens are a stack in `state["nav"]`; each holds what it needs.
pub fn top(state: &Value) -> &Value {
    static NONE: Value = Value::Null;
    state["nav"].as_array().and_then(|nav| nav.last()).unwrap_or(&NONE)
}

pub fn set(state: &mut Value, key: &str, value: impl Into<Value>) {
    if let Some(top) = state["nav"].as_array_mut().and_then(|nav| nav.last_mut()) {
        top[key] = value.into();
    }
}

pub fn push(state: &mut Value, screen: Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 24) {
        nav.push(screen);
    }
}

pub fn pop(state: &mut Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
        nav.pop();
    }
}

/// Sets a filter and starts the result from its beginning.
pub fn pick(state: &mut Value, key: &str, value: impl Into<Value>) {
    set(state, key, value);
    restart(state);
}

fn restart(state: &mut Value) {
    set(state, "start", 0);
    set(state, "shown", 0);
}

/// How to draw the next view.
#[derive(Default)]
pub struct Draw {
    /// Download again even if the saved copy is recent.
    pub force: bool,
    pub notice: Option<(String, bool)>,
}

impl Draw {
    pub fn said(text: impl Into<String>) -> Self {
        Self { force: false, notice: Some((text.into(), true)) }
    }

    /// Adds the notice, or the reason why saved data is shown after an explicit refresh.
    pub fn reply(self, mut reply: Value, stale: Option<&str>) -> Value {
        let stale = stale.filter(|_| self.force).map(|why| (format!("Showing the saved copy. {why}"), false));
        if let Some((text, success)) = self.notice.or(stale) {
            reply["effects"] = ui::toast(&text, "", success)["effects"].take();
        }
        reply
    }
}

pub enum Step {
    Draw(Draw),
    /// An action that only the extension itself knows.
    Act(String, Value),
    Done(Value),
}

/// Waits a little while someone types, before a search that has to load pictures.
pub async fn typing(op: &str) {
    if op == "extension:search-text-changed" {
        tokio::time::sleep(TYPING_PAUSE).await;
    }
}

/// Handles everything that works the same in all extensions of the lane.
pub async fn step(
    ctx: &ExtensionContext,
    op: &str,
    payload: &Value,
    state: &mut Value,
    first: Value,
) -> Result<Step, String> {
    match op {
        "extension:run-command" => {
            *state = json!({"nav": [first]});
            let typed = ui::clean_line(ui::text(payload, "searchText"), 200);
            if !typed.is_empty() {
                set(state, "q", typed);
            }
        }
        "extension:search-text-changed" => {
            set(state, "q", ui::clean_line(ui::text(payload, "searchText"), 200));
            restart(state);
        }
        "extension:load-more" => grow(state),
        "extension:refresh-session" => {}
        "extension:invoke-action" => {
            if let Some((verb, data)) = ui::route(state, payload) {
                return act(ctx, state, verb, data).await;
            }
        }
        _ => return Ok(Step::Done(sdk::unchanged())),
    }
    Ok(Step::Draw(Draw::default()))
}

async fn act(ctx: &ExtensionContext, state: &mut Value, verb: String, data: Value) -> Result<Step, String> {
    let text = data.as_str().unwrap_or_default();
    let mut draw = Draw::default();
    match verb.as_str() {
        "open" => return ui::open_url(ctx, text).await.map(Step::Done),
        "copy" => return copy(ctx, text).await.map(Step::Done),
        "paste" => return paste(ctx, text).await.map(Step::Done),
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
            return Ok(Step::Done(sdk::unchanged()));
        }
        "push" => push(state, data),
        "back" => pop(state),
        "refresh" => {
            draw.force = true;
            lock(&MISSING).take();
        }
        "more" => grow(state),
        "jump" => {
            restart(state);
            set(state, "start", data);
        }
        _ => return Ok(Step::Act(verb, data)),
    }
    Ok(Step::Draw(draw))
}

pub async fn copy(ctx: &ExtensionContext, text: &str) -> CoreResult {
    ui::copy_text(ctx, text, "Copied to clipboard").await
}

pub async fn paste(ctx: &ExtensionContext, text: &str) -> CoreResult {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste into the active app")?;
    Ok(sdk::unchanged())
}

/// Completes a view, with Back on inner screens.
pub fn finish(mut view: ui::View, state: &mut Value, title: &str, mut root: Value) -> Value {
    if list(&state["nav"]).len() > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// Completes a view of downloaded data, with Refresh.
pub fn finish_loaded(mut view: ui::View, state: &mut Value, title: &str, mut root: Value) -> Value {
    let mut ids = list(&root["props"]["actionIds"]).to_vec();
    ids.push(json!(view.action("Refresh", "refresh", Value::Null)));
    root["props"]["actionIds"] = Value::Array(ids);
    finish(view, state, title, root)
}

/// A full screen that says what went wrong and offers Refresh.
pub fn trouble(state: &mut Value, title: &str, reason: &str) -> Value {
    let (heading, reason) = (ui::escape_markdown(title), ui::escape_markdown(reason));
    let markdown = format!("# Could not load {heading}\n\n{reason}\n\nPress Refresh to try again.");
    finish_loaded(ui::View::default(), state, title, ui::node("Detail", json!({"markdown": markdown}), vec![]))
}

/// Properties of a list or grid that the extension filters itself.
pub fn searchable(state: &Value, placeholder: &str) -> Value {
    json!({
        "searchBarPlaceholder": placeholder,
        "searchText": ui::text(top(state), "q"),
        "filtering": false,
        "__hasServerSearch": true,
    })
}

// ---------------------------------------------------------------- Paging

/// The part of a long result that is on screen.
pub struct Window {
    pub start: usize,
    pub end: usize,
    total: usize,
}

impl Window {
    pub fn of(state: &Value, total: usize) -> Self {
        let read = |key: &str| top(state)[key].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let start = Some(read("start")).filter(|start| *start < total).unwrap_or(0);
        let shown = read("shown").clamp(PAGE, SPAN);
        Self { start, end: start.saturating_add(shown).min(total), total }
    }

    fn more(&self) -> bool {
        self.end < self.total && self.end - self.start < SPAN
    }

    pub fn title(&self, noun: &str) -> String {
        if self.start == 0 && self.end == self.total {
            format!("{} {noun}", self.total)
        } else {
            format!("{}\u{2013}{} of {} {noun}", self.start + 1, self.end, self.total)
        }
    }

    /// Adds loading while scrolling, and steps between pages of a very long result.
    pub fn apply(&self, view: &mut ui::View, props: &mut Value) {
        let mut ids = list(&props["actionIds"]).to_vec();
        if self.more() {
            ids.push(json!(view.action("Show More", "more", Value::Null)));
        } else if self.end < self.total {
            ids.push(json!(view.action("Next Page", "jump", self.end)));
        }
        if self.start > 0 {
            ids.push(json!(view.action("Previous Page", "jump", self.start.saturating_sub(SPAN))));
        }
        props["__hasMore"] = json!(self.more());
        props["actionIds"] = Value::Array(ids);
    }
}

fn grow(state: &mut Value) {
    let shown = top(state)["shown"].as_u64().unwrap_or_default().max(PAGE as u64) + PAGE as u64;
    set(state, "shown", shown.min(SPAN as u64));
}

// ---------------------------------------------------------------- Numbers

/// A plain number such as `1920` or `600,25`. Nothing else may be in the text.
pub fn decimal(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let plain = text.bytes().all(|b| b.is_ascii_digit() || b == b'.') && text.bytes().any(|b| b.is_ascii_digit());
    text.parse().ok().filter(|n: &f64| plain && *n <= 1e12)
}

/// The number at the start of `24px` or `1.5 rem`.
pub fn amount(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text.find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ',')).unwrap_or(text.len());
    let unit = text[end..].trim();
    decimal(&text[..end]).filter(|_| unit.chars().all(|c| c.is_ascii_alphabetic()))
}

/// At most `places` decimals, without zeros at the end.
pub fn short(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    if text == "-0" { "0".into() } else { text.into() }
}

// ---------------------------------------------------------------- Lists the user makes

/// Entries of a saved list. Each has its own `id`.
pub async fn entries(ctx: &ExtensionContext, store: &str) -> Result<Vec<Value>, String> {
    let saved = sdk::read_store(ctx, store).await.map_err(|_| "Your saved entries could not be read")?;
    Ok(list(&saved["list"]).to_vec())
}

pub async fn add_entry(ctx: &ExtensionContext, store: &str, mut entry: Value) -> Result<(), String> {
    let change = move |saved: &mut Value| {
        let id = saved["next"].as_u64().unwrap_or(1);
        entry["id"] = json!(id.to_string());
        let mut entries = list(&saved["list"]).to_vec();
        if entries.len() >= 500 {
            return Err("There are already 500 saved entries. Delete some first.".into());
        }
        entries.push(entry);
        *saved = json!({"next": id + 1, "list": entries});
        Ok(())
    };
    sdk::update_store(ctx, store, change).await.map(drop)
}

/// Removes one entry, or all when `id` is `None`.
pub async fn remove_entries(ctx: &ExtensionContext, store: &str, id: Option<&str>) -> Result<(), String> {
    let id = id.map(str::to_owned);
    let change = move |saved: &mut Value| {
        let mut entries = list(&saved["list"]).to_vec();
        entries.retain(|entry| id.as_deref().is_some_and(|id| entry["id"] != id));
        saved["list"] = Value::Array(entries);
        Ok(())
    };
    sdk::update_store(ctx, store, change).await.map(drop)
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title,
        "message": "This cannot be undone.",
        "buttons": ["Cancel", button],
        "type": "warning",
        "defaultId": 0,
        "cancelId": 0,
    });
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

// ---------------------------------------------------------------- Forms

pub fn text_field(id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    let props = json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder, "required": true});
    ui::node("Form.TextField", props, vec![])
}

/// Replaces what is typed in a text field, unless it no longer holds `shown`.
pub fn replace_text(field: &mut Value, shown: &str, value: &str) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let token = format!("r-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let props = &mut field["props"];
    (props["value"], props["replacementBase"], props["replacementId"]) = (json!(value), json!(shown), json!(token));
}

pub fn choices(id: &str, title: &str, value: &str, options: &[(&str, &str)]) -> Value {
    let options = options.iter().map(|(value, title)| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]));
    ui::node("Form.Dropdown", json!({"id": id, "title": title, "value": value}), options.collect())
}

// ---------------------------------------------------------------- Text the user works on

/// Selected text, or nothing when the program in front has no selection or does not share it.
pub async fn selection(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.selection.read", json!({"kind": "text"})).await;
    reply.ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

pub async fn clipboard(ctx: &ExtensionContext) -> String {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await;
    reply.ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawings_get_a_size_and_keep_their_proportions() {
        let small = r#"<?xml version="1.0"?><svg fill="currentColor" height="1em" style="flex:none" viewBox="0 0 24 12" width="1em"><title>a > b</title></svg>"#;
        let big = sized(small, 144.0);
        assert!(big.starts_with("<svg width=\"144\" height=\"72\" viewBox=\"0 0 24 12\" fill=\"currentColor\""), "{big}");
        assert!(big.contains("xmlns=") && big.ends_with("<title>a > b</title></svg>") && !big.contains("1em"), "{big}");
        for odd in ["", "<svg", "<svg viewBox=\"0 0 0 0\"></svg>", "<svg viewBox='", "<svg a=>\u{436}"] {
            sized(odd, 144.0);
            tinted(odd, "#fff");
        }
    }

    fn drawn(picture: &Value) -> String {
        let source = picture["source"].as_str().unwrap().split_once(',').unwrap().1;
        String::from_utf8(STANDARD.decode(source).unwrap()).unwrap()
    }

    #[test]
    fn colours_follow_the_theme_or_the_tint() {
        let mono = picture("<svg fill=\"currentColor\"></svg>").unwrap();
        assert_ne!(mono["source"]["light"], mono["source"]["dark"]);
        assert_eq!(picture("<svg><filter/></svg>"), None);
        assert!(drawn(&tinted("<svg><path/></svg>", "#123456").unwrap()).contains(" fill=\"#123456\""));
        let own = drawn(&tinted("<svg fill=\"none\" stroke=\"currentColor\"></svg>", "#123456").unwrap());
        assert!(own.contains("fill=\"none\"") && own.contains("stroke=\"#123456\""), "{own}");
        assert!(is_svg(b"<svg></svg>\n") && !is_svg(b"<html></html>") && !is_svg(&[0xff, 0xfe]));
    }

    #[test]
    fn a_long_result_grows_and_then_steps() {
        let mut state = json!({"nav": [{}]});
        assert_eq!(Window::of(&state, 1000).end, PAGE);
        for _ in 0..20 {
            grow(&mut state);
        }
        let full = Window::of(&state, 1000);
        assert_eq!((full.start, full.end, full.more()), (0, SPAN, false));
        set(&mut state, "start", 960);
        assert_eq!(Window::of(&state, 1000).title("icons"), "961\u{2013}1000 of 1000 icons");
        assert_eq!(Window::of(&state, 5).title("icons"), "5 icons");
        assert_eq!(Window::of(&state, 0).end, 0);
        assert_eq!(Window::of(&json!(null), 3).end, 3);
    }

    #[test]
    fn words_match_in_any_order_and_script() {
        assert!(has_words("arrow down left", "LEFT arrow") && has_words("стрелка вниз", "Вниз"));
        assert!(!has_words("arrow", "arrow up") && has_words("anything", "  "));
        assert_eq!([closeness("Heart", "heart"), closeness("Heart-off", "heart"), closeness("x", "heart")], [0, 1, 2]);
    }

    #[test]
    fn numbers_are_read_strictly_and_written_short() {
        assert_eq!([decimal("1920"), decimal(" 600,25 "), decimal(".5")], [Some(1920.0), Some(600.25), Some(0.5)]);
        for bad in ["", ".", "-5", "1e5", "1.2.3", "12px", "inf", "NaN", "٣", "9999999999999", "🎨"] {
            assert_eq!(decimal(bad), None, "{bad}");
        }
        assert_eq!([amount("24px"), amount("1.5 rem"), amount("16")], [Some(24.0), Some(1.5), Some(16.0)]);
        for bad in ["px", "24 apples and pears", "24пкс", "1-2", ""] {
            assert_eq!(amount(bad), None, "{bad}");
        }
        assert_eq!([short(1080.0, 2), short(823.529, 2), short(-0.0001, 2), short(100.0, 0)], ["1080", "823.53", "0", "100"]);
    }
}
