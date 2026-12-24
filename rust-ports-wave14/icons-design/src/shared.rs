//! What the lane shares: cached catalogs and files, SVG preparation, a stack of screens with the
//! actions that mean the same everywhere, paging, and saving files.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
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
const FILE_LIMIT: usize = 32 * 1024 * 1024;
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

pub async fn remember(ctx: &ExtensionContext, key: &'static str, value: &str) {
    let value = value.to_owned();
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
            let reply = web::Request::get(&want.url).limit(8 * SVG_LIMIT).send().await?.success()?;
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

pub async fn file(ctx: &ExtensionContext, want: &Want, good: Good) -> Result<Bytes, String> {
    obtain(folder(ctx), want.clone(), good).await.map(|(_, bytes)| bytes)
}

/// The files for one screen, by the position of each request.
pub async fn files(ctx: &ExtensionContext, wants: &[Want], good: Good) -> Vec<Option<Bytes>> {
    let folder = folder(ctx);
    let mut waiting = wants.iter().filter(|want| known(&want.key).is_none()).cloned();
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
pub fn attributes(mut text: &str) -> Vec<(&str, &str)> {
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
pub fn sized(svg: &str, side: f64) -> String {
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

/// One picture for the light theme and one for the dark theme.
pub fn themed(light: &str, dark: &str) -> Value {
    json!({"source": {"light": light, "dark": dark}})
}

/// A drawing as an image. Parts in the text colour follow the theme.
pub fn picture(svg: &str) -> Option<Value> {
    themed_drawing(svg, svg, ICON)
}

/// A picture with a longer edge than an icon.
pub fn wide_picture(svg: &str, side: f64) -> Option<Value> {
    themed_drawing(svg, svg, side)
}

/// An icon with another drawing for the dark theme.
pub fn picture_pair(light: &str, dark: &str) -> Option<Value> {
    themed_drawing(light, dark, ICON)
}

fn themed_drawing(light: &str, dark: &str, side: f64) -> Option<Value> {
    if !drawable(light) || !drawable(dark) {
        return None;
    }
    let coloured = |svg: &str, colour: &str| data_uri(&sized(svg, side).replace("currentColor", colour));
    let (light, dark) = (coloured(light, "#1c1c1e"), coloured(dark, "#ececf0"));
    Some(if light == dark { json!({"source": light}) } else { themed(&light, &dark) })
}

/// The drawing on a plain background, for artwork made for one theme only.
pub fn backed(svg: &str, colour: &str, side: f64) -> String {
    let svg = sized(svg, side);
    let Some((start, end)) = outer(&svg) else { return svg };
    let attributes = attributes(&svg[start..end]);
    let bounds = attributes.iter().find(|(name, _)| *name == "viewBox").map_or("0 0 24 24", |(_, value)| *value);
    let bounds: Vec<&str> = bounds.split(' ').collect();
    let [x, y, width, height] = bounds[..] else { return svg.clone() };
    let plate = format!("<rect x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\" fill=\"{colour}\"/>");
    format!("{}>{plate}{}", &svg[..end], &svg[end + 1..])
}

/// Stands in for a picture that could not be loaded. No letters: the app draws SVG without fonts.
pub fn placeholder() -> Value {
    json!({"source": data_uri(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"144\" height=\"144\" viewBox=\"0 0 144 144\">\
         <rect x=\"12\" y=\"12\" width=\"120\" height=\"120\" rx=\"24\" fill=\"#8e8e93\" fill-opacity=\"0.25\"/>\
         <circle cx=\"52\" cy=\"54\" r=\"9\" fill=\"#8e8e93\"/>\
         <path d=\"M32 104 L62 74 L78 90 L92 76 L112 96 V104 Z\" fill=\"#8e8e93\"/></svg>",
    )})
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

fn push(state: &mut Value, screen: Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 24) {
        nav.push(screen);
    }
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
            tokio::time::sleep(TYPING_PAUSE).await;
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
        "copy-svg" | "paste-svg" => {
            let art = svg(ctx, &Want::new(ui::text(&data, "key"), ui::text(&data, "url"))).await?;
            let done = if verb == "copy-svg" { copy(ctx, &art).await } else { paste(ctx, &art).await };
            return done.map(Step::Done);
        }
        "save" => {
            let reply = web::Request::get(ui::text(&data, "url")).limit(FILE_LIMIT).timeout(60);
            let bytes = reply.send().await?.success()?.body;
            let place = match ui::text(&data, "folder") {
                "" => downloads()?,
                folder => expand(folder)?,
            };
            let path = save(place, ui::text(&data, "name").to_owned(), bytes).await?;
            draw = saved(state, &path);
        }
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
            return Ok(Step::Done(sdk::unchanged()));
        }
        "reveal" => {
            let shown = ctx.host("host.shell.reveal", json!({"path": text})).await?;
            ui::checked(shown, "Tezbar could not show the file")?;
            return Ok(Step::Done(sdk::unchanged()));
        }
        "push" => push(state, data),
        "back" => {
            if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
                nav.pop();
            }
        }
        "refresh" => draw.force = true,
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

/// Data for the `copy-svg` and `paste-svg` actions.
pub fn art(key: &str, url: &str) -> Value {
    json!({"key": key, "url": url})
}

/// Data for the `save` action: a file in the Downloads folder.
pub fn download(url: &str, name: &str) -> Value {
    json!({"url": url, "name": name})
}

/// Notes a finished download, so that the view offers to show it.
pub fn saved(state: &mut Value, path: &Path) -> Draw {
    state["saved"] = json!(path.to_string_lossy());
    Draw::said(format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy()))
}

/// Completes a view: Back on inner screens, the last download, and Refresh.
pub fn finish(mut view: ui::View, state: &mut Value, title: &str, mut root: Value) -> Value {
    let form = root["type"] == "Form";
    let props = &mut root["props"];
    if list(&state["nav"]).len() > 1 {
        props["backActionId"] = json!(view.callback("back", Value::Null));
    }
    // Drawing a form again would discard what was typed.
    if !form {
        let mut ids = list(&props["actionIds"]).to_vec();
        if let Some(path) = state["saved"].as_str() {
            ids.push(json!(view.action("Show Last Download", "reveal", path)));
            ids.push(json!(view.action("Copy Path of Last Download", "copy", path)));
        }
        ids.push(json!(view.action("Refresh", "refresh", Value::Null)));
        props["actionIds"] = Value::Array(ids);
    }
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// A full screen that says what went wrong and offers Refresh.
pub fn trouble(state: &mut Value, title: &str, reason: &str) -> Value {
    failure(ui::View::default(), state, (title, reason), vec![])
}

/// The same for a service that needs the user's key, which may be wrong.
pub fn refused(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = ui::View::default();
    let ids = vec![view.action("Open Settings", "settings", Value::Null)];
    failure(view, state, (title, reason), ids)
}

fn failure(view: ui::View, state: &mut Value, (title, reason): (&str, &str), ids: Vec<String>) -> Value {
    let (heading, reason) = (ui::escape_markdown(title), ui::escape_markdown(reason));
    let markdown = format!("# Could not load {heading}\n\n{reason}\n\nPress Refresh to try again.");
    finish(view, state, title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
}

/// A full screen for something the user has to set first.
pub fn setup(state: &mut Value, title: &str, text: &str, link: (&str, &str)) -> Value {
    let mut view = ui::View::default();
    let ids = [view.action("Open Settings", "settings", Value::Null), view.action(link.0, "open", link.1)];
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), ui::escape_markdown(text));
    finish(view, state, title, ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]))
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
    /// The most entries on one page.
    span: usize,
}

impl Window {
    pub fn of(state: &Value, total: usize) -> Self {
        let read = |key: &str| top(state)[key].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let start = Some(read("start")).filter(|start| *start < total).unwrap_or(0);
        let shown = read("shown").clamp(PAGE, SPAN);
        Self { start, end: start.saturating_add(shown).min(total), total, span: SPAN }
    }

    /// Pages of a fixed size, for large pictures.
    pub fn pages(state: &Value, total: usize, size: usize) -> Self {
        let start = Self::of(state, total).start;
        Self { start, end: start.saturating_add(size).min(total), total, span: size }
    }

    fn more(&self) -> bool {
        self.end < self.total && self.end - self.start < self.span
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
            ids.push(json!(view.action("Previous Page", "jump", self.start.saturating_sub(self.span))));
        }
        props["__hasMore"] = json!(self.more());
        props["actionIds"] = Value::Array(ids);
    }
}

fn grow(state: &mut Value) {
    let shown = top(state)["shown"].as_u64().unwrap_or_default().max(PAGE as u64) + PAGE as u64;
    set(state, "shown", shown.min(SPAN as u64));
}

// ---------------------------------------------------------------- Metadata

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

/// A link row, or plain text when the address is not one a browser should open.
pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => {
            let props = json!({"title": title, "text": text, "target": target});
            ui::node(&format!("{kind}.Metadata.Link"), props, vec![])
        }
        None => label(kind, title, text),
    }
}

pub fn tags<'a>(kind: &str, title: &str, texts: impl IntoIterator<Item = &'a str>) -> Value {
    let tag = format!("{kind}.Metadata.TagList.Item");
    let children = texts.into_iter().map(|text| ui::node(&tag, json!({"text": text}), vec![])).collect();
    ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), children)
}

// ---------------------------------------------------------------- Saving

/// Test builds never fall back to the real home folder.
#[cfg(feature = "fixture-network")]
pub fn home() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_PORT_FIXTURE_HOME").map(PathBuf::from)
}

#[cfg(not(feature = "fixture-network"))]
pub fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

#[cfg(feature = "fixture-network")]
fn system_downloads() -> Option<PathBuf> {
    None
}

#[cfg(not(feature = "fixture-network"))]
fn system_downloads() -> Option<PathBuf> {
    dirs::download_dir()
}

pub fn downloads() -> Result<PathBuf, String> {
    let folder = system_downloads().or_else(|| Some(home()?.join("Downloads")));
    folder.ok_or_else(|| "The Downloads folder was not found".into())
}

/// A folder the user typed. `~` is the home folder.
pub fn expand(folder: &str) -> Result<PathBuf, String> {
    let folder = folder.trim();
    let path = match folder.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let rest = rest.trim_start_matches(['/', '\\']);
            if rest.eq_ignore_ascii_case("downloads") {
                return downloads();
            }
            home().ok_or("The home folder was not found")?.join(rest)
        }
        _ => PathBuf::from(folder),
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Err("The download folder must be a full path, or start with ~".into())
    }
}

/// A name that works on every system, with its extension kept.
pub fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .collect();
    let clean = clean.trim_matches([' ', '.', '-']);
    let (stem, ending) = clean.rsplit_once('.').unwrap_or((clean, ""));
    let stem: String = stem.chars().take(100).collect();
    let device = stem.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let numbered = device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT"));
    let stem = if stem.is_empty() || numbered || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        format!("file-{stem}")
    } else {
        stem
    };
    let ending: String = ending.chars().filter(char::is_ascii_alphanumeric).take(10).collect();
    if ending.is_empty() { stem } else { format!("{stem}.{ending}") }
}

/// Writes next to earlier files, never over them.
pub async fn save(folder: PathBuf, name: String, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let name = file_name(&name);
    let work = move || {
        std::fs::create_dir_all(&folder)?;
        let (stem, ending) = name.rsplit_once('.').unwrap_or((&name, ""));
        let dot = if ending.is_empty() { "" } else { "." };
        for copy in 1..1000 {
            let number = if copy == 1 { String::new() } else { format!(" {copy}") };
            let path = folder.join(format!("{stem}{number}{dot}{ending}"));
            match std::fs::File::create_new(&path) {
                Ok(mut file) => {
                    if let Err(error) = std::io::Write::write_all(&mut file, &bytes) {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(error);
                    }
                    return Ok(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    };
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| "Saving was interrupted")?
        .map_err(|error| format!("Could not save the file: {error}"))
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
        let plain = sized("<svg width='10px' height='40'></svg>", 80.0);
        assert!(plain.contains("width=\"20\" height=\"80\" viewBox=\"0 0 10 40\""), "{plain}");
        for odd in ["", "<svg", "<svg viewBox=\"0 0 0 0\"></svg>", "<svg viewBox='", "<svg a=>ж"] {
            sized(odd, 144.0);
        }
    }

    #[test]
    fn text_colour_follows_the_theme() {
        let mono = picture("<svg fill=\"currentColor\"></svg>").unwrap();
        assert_ne!(mono["source"]["light"], mono["source"]["dark"]);
        assert!(picture("<svg fill=\"#fff\"></svg>").unwrap()["source"].is_string());
        assert_eq!(picture("<svg><filter/></svg>"), None);
        let backed = backed("<svg viewBox=\"0 0 2 1\"><path/></svg>", "#000", ICON);
        assert!(backed.contains("><rect x=\"0\" y=\"0\" width=\"2\" height=\"1\" fill=\"#000\"/><path/></svg>"), "{backed}");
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
        let last = Window::of(&state, 1000);
        assert_eq!(last.title("icons"), "961\u{2013}1000 of 1000 icons");
        assert_eq!(Window::of(&state, 5).title("icons"), "5 icons");
        assert_eq!(Window::of(&state, 0).end, 0);
        assert_eq!(Window::of(&json!(null), 3).end, 3);
        let page = Window::pages(&state, 970, 24);
        assert_eq!((page.start, page.end, page.more()), (960, 970, false));
    }

    #[test]
    fn saved_names_are_safe_and_kept_readable() {
        for (given, expected) in [
            ("korean-air-logo.svg", "korean-air-logo.svg"),
            ("../../etc/passwd", "etc-passwd"),
            ("a:b?.png", "a-b-.png"),
            ("логотип 🎨.svg", "логотип 🎨.svg"),
            ("CON.svg", "file-CON.svg"),
            ("...", "file-"),
        ] {
            assert_eq!(file_name(given), expected);
        }
        assert_eq!(file_name(&format!("{}.svg", "ж".repeat(500))).chars().count(), 104);
    }

    #[tokio::test]
    async fn a_second_download_does_not_replace_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("new");
        let first = save(place.clone(), "a.svg".into(), b"1".to_vec()).await.unwrap();
        let second = save(place, "a.svg".into(), b"2".to_vec()).await.unwrap();
        assert!(first.ends_with("a.svg") && second.ends_with("a 2.svg"));
        assert_eq!(std::fs::read(first).unwrap(), b"1");
    }

    #[test]
    fn only_full_paths_are_accepted() {
        assert!(expand("").is_err() && expand("pictures").is_err() && expand("~other/x").is_err());
        assert!(expand("~/Pictures/logos").is_ok_and(|p| p.is_absolute() && p.ends_with("Pictures/logos")));
    }

    #[test]
    fn words_match_in_any_order_and_script() {
        assert!(has_words("arrow down left", "LEFT arrow") && has_words("стрелка вниз", "Вниз"));
        assert!(!has_words("arrow", "arrow up") && has_words("anything", "  "));
        assert_eq!([closeness("Heart", "heart"), closeness("Heart-off", "heart"), closeness("x", "heart")], [0, 1, 2]);
    }
}
