//! What this lane shares: catalogs cached with an expiry, npm packages read through jsDelivr,
//! icon files kept on disk, paging, and the common screens and actions.
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const DAY: i64 = 24 * 60 * 60;
/// After a failed update the old copy is used this long before the next attempt.
const RETRY: i64 = 5 * 60;
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: Duration = Duration::from_millis(250);

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn strings(value: &Value) -> Vec<String> {
    list(value).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the user typed, as one short line.
pub fn typed(payload: &Value) -> String {
    ui::clean_line(ui::text(payload, "searchText"), 200)
}

// ---------------------------------------------------------------- Cached catalogs

struct Entry<T> {
    key: String,
    until: i64,
    notice: Option<String>,
    data: Arc<T>,
}

pub struct Loaded<T> {
    pub data: Arc<T>,
    /// Why this is an older copy, when an update failed.
    pub notice: Option<String>,
}

/// One downloaded catalog: in memory, and in the extension's data folder.
pub struct Catalog<T: 'static> {
    name: &'static str,
    max_age: i64,
    parse: fn(&Value) -> Result<T, String>,
    slot: Mutex<Option<Entry<T>>>,
}

impl<T> Catalog<T> {
    pub const fn new(name: &'static str, max_age: i64, parse: fn(&Value) -> Result<T, String>) -> Self {
        Self { name, max_age, parse, slot: Mutex::new(None) }
    }

    fn keep(&self, key: &str, until: i64, notice: Option<String>, data: T) -> Loaded<T> {
        let data = Arc::new(data);
        *lock(&self.slot) =
            Some(Entry { key: key.into(), until, notice: notice.clone(), data: data.clone() });
        Loaded { data, notice }
    }

    /// `fetch` gets the stored copy, if any, and returns the current one.
    pub async fn load<F, Fut>(
        &self,
        ctx: &ExtensionContext,
        key: &str,
        force: bool,
        fetch: F,
    ) -> Result<Loaded<T>, String>
    where
        F: FnOnce(Option<Value>) -> Fut,
        Fut: Future<Output = Result<Value, String>>,
    {
        let now = Utc::now().timestamp();
        if !force {
            if let Some(entry) = lock(&self.slot).as_ref().filter(|e| e.key == key && now < e.until) {
                return Ok(Loaded { data: entry.data.clone(), notice: entry.notice.clone() });
            }
        }
        let stored = match sdk::read_store(ctx, self.name).await {
            Ok(stored) => stored,
            Err(_) => {
                // A damaged cache holds nothing worth keeping, and would block every later write.
                let file = ctx.paths.data_dir.join(self.name).join("storage.json");
                let _ = tokio::fs::remove_file(file).await;
                Value::Null
            }
        };
        let previous = Some(&stored["value"])
            .filter(|v| stored["key"] == key && !v.is_null())
            .and_then(|v| (self.parse)(v).ok().map(|parsed| (v.clone(), parsed)));
        let age = now - stored["checkedAt"].as_i64().unwrap_or_default();
        let (raw, parsed) = match previous {
            Some((_, parsed)) if !force && (0..self.max_age).contains(&age) => {
                return Ok(self.keep(key, now - age + self.max_age, None, parsed));
            }
            Some((raw, parsed)) => (Some(raw), Some(parsed)),
            None => (None, None),
        };
        let fresh = match fetch(raw).await {
            Ok(value) => (self.parse)(&value).map(|parsed| (value, parsed)),
            Err(error) => Err(error),
        };
        match (fresh, parsed) {
            (Ok((value, data)), _) => {
                let entry = json!({"key": key, "checkedAt": now, "value": value});
                // Without a stored copy the next start downloads again; that is not an error now.
                let _ = sdk::update_store(ctx, self.name, move |store| {
                    *store = entry;
                    Ok(())
                })
                .await;
                Ok(self.keep(key, now + self.max_age, None, data))
            }
            (Err(error), Some(old)) => Ok(self.keep(key, now + RETRY, Some(error), old)),
            (Err(error), None) => Err(error),
        }
    }
}

/// A choice the user made inside a command, such as the icon size.
pub async fn recall(ctx: &ExtensionContext, key: &str, allowed: &[&str]) -> Option<String> {
    let store = sdk::read_store(ctx, "choices").await.ok()?;
    store[key].as_str().filter(|v| allowed.contains(v)).map(str::to_owned)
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

// ---------------------------------------------------------------- npm through jsDelivr

/// The exact version that a tag or range such as `latest` or `14` stands for.
pub async fn npm_version(package: &str, wanted: &str) -> Result<String, String> {
    let url = format!(
        "https://data.jsdelivr.com/v1/packages/npm/{package}/resolved?specifier={}",
        sdk::encode_component(wanted)
    );
    let reply = web::Request::get(url).json().await?;
    match reply["version"].as_str() {
        Some(version) if safe_name(version) => Ok(version.into()),
        _ => Err(format!("npm has no version {wanted} of {package}")),
    }
}

pub fn npm_file(package: &str, version: &str, path: &str) -> String {
    format!("https://cdn.jsdelivr.net/npm/{package}@{version}/{path}")
}

// ---------------------------------------------------------------- Icon files

/// Plain file names only, so that a catalog cannot point outside the cache folder.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

pub struct IconFile {
    pub name: String,
    pub url: String,
}

fn icon_folder(ctx: &ExtensionContext, set: &str) -> PathBuf {
    ctx.paths.data_dir.join("icon-files").join(set)
}

fn as_svg(bytes: Vec<u8>) -> Option<String> {
    let text = String::from_utf8(bytes).ok()?;
    (text.contains("<svg") && text.trim_end().ends_with("</svg>")).then_some(text)
}

/// Drawings already read in this process, by set and name.
static DRAWINGS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn memorise(set: &str, drawings: &[(String, String)]) {
    let mut slot = lock(&DRAWINGS);
    let known = slot.get_or_insert_default();
    if known.len() > 4000 {
        known.clear();
    }
    known.extend(drawings.iter().map(|(name, svg)| (format!("{set}/{name}"), svg.clone())));
}

fn remembered(set: &str, name: &str) -> Option<String> {
    lock(&DRAWINGS).as_ref()?.get(&format!("{set}/{name}")).cloned()
}

/// Saves downloads for the next start. They are already in memory, so a failure costs nothing now.
async fn save(folder: PathBuf, drawings: Vec<(String, String)>) {
    let _ = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&folder)?;
        for (name, svg) in drawings {
            let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
            std::io::Write::write_all(&mut temp, svg.as_bytes())?;
            temp.persist(folder.join(format!("{name}.svg"))).map_err(|e| e.error)?;
        }
        Ok::<_, std::io::Error>(())
    })
    .await;
}

async fn download(file: IconFile) -> Result<(String, String), String> {
    let reply = web::Request::get(&file.url).limit(256 * 1024).send().await?.success()?;
    Ok((file.name, as_svg(reply.body).ok_or("The icon file is not an SVG image")?))
}

/// Reads one icon, from memory or disk when it is there.
pub async fn icon_file(ctx: &ExtensionContext, set: &str, file: IconFile) -> Result<String, String> {
    if !safe_name(&file.name) {
        return Err("This icon has an unusable name".into());
    }
    if let Some(svg) = remembered(set, &file.name) {
        return Ok(svg);
    }
    let folder = icon_folder(ctx, set);
    if let Ok(bytes) = tokio::fs::read(folder.join(format!("{}.svg", file.name))).await {
        if let Some(svg) = as_svg(bytes) {
            return Ok(svg);
        }
    }
    let drawing = download(file).await?;
    let svg = drawing.1.clone();
    memorise(set, std::slice::from_ref(&drawing));
    save(folder, vec![drawing]).await;
    Ok(svg)
}

/// The icons for one page. Slow or missing files are left out rather than holding up the page.
pub async fn icon_files(ctx: &ExtensionContext, set: &str, files: Vec<IconFile>) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let mut unknown = Vec::new();
    for file in files.into_iter().filter(|f| safe_name(&f.name)) {
        match remembered(set, &file.name) {
            Some(svg) => {
                found.insert(file.name, svg);
            }
            None => unknown.push(file),
        }
    }
    if unknown.is_empty() {
        return found;
    }
    let folder = icon_folder(ctx, set);
    let local = folder.clone();
    let read = tokio::task::spawn_blocking(move || {
        let (mut saved, mut missing) = (Vec::new(), Vec::new());
        for file in unknown {
            match std::fs::read(local.join(format!("{}.svg", file.name))).ok().and_then(as_svg) {
                Some(svg) => saved.push((file.name, svg)),
                None => missing.push(file),
            }
        }
        (saved, missing)
    });
    let Ok((mut drawings, missing)) = read.await else { return found };
    let saved = drawings.len();
    let mut missing = missing.into_iter();
    let mut running = tokio::task::JoinSet::new();
    for file in missing.by_ref().take(16) {
        running.spawn(download(file));
    }
    let _ = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(done) = running.join_next().await {
            if let Ok(Ok(drawing)) = done {
                drawings.push(drawing);
            }
            if let Some(file) = missing.next() {
                running.spawn(download(file));
            }
        }
    })
    .await;
    memorise(set, &drawings);
    let new = drawings[saved..].to_vec();
    found.extend(drawings);
    if !new.is_empty() {
        save(folder, new).await;
    }
    found
}

/// Removes the files of versions that are no longer shown.
pub async fn keep_only(ctx: &ExtensionContext, set: &str) {
    let (folder, set) = (ctx.paths.data_dir.join("icon-files"), set.to_owned());
    let _ = tokio::task::spawn_blocking(move || {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.file_name() != set.as_str() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    })
    .await;
}

pub fn data_uri(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg))
}

/// An image that is one picture in the light theme and another in the dark theme.
pub fn themed(light: String, dark: String) -> Value {
    if light == dark {
        json!({"source": light})
    } else {
        json!({"source": {"light": light, "dark": dark}})
    }
}

// ---------------------------------------------------------------- Paging

const PAGE: usize = 96;
/// The most icons in one view; its size is limited. Further ones are a step away.
const SPAN: usize = 480;

pub struct Window {
    pub start: usize,
    pub end: usize,
    pub total: usize,
}

impl Window {
    pub fn of(state: &Value, total: usize) -> Self {
        let read = |key: &str| usize::try_from(state[key].as_u64().unwrap_or_default()).unwrap_or(0);
        let start = Some(read("offset")).filter(|o| *o < total).unwrap_or(0);
        let shown = read("shown").clamp(PAGE, SPAN);
        Self { start, end: start.saturating_add(shown).min(total), total }
    }

    pub fn more(&self) -> bool {
        self.end < self.total && self.end - self.start < SPAN
    }

    pub fn grow(state: &mut Value) {
        let shown = state["shown"].as_u64().unwrap_or(PAGE as u64) + PAGE as u64;
        state["shown"] = json!(shown.min(SPAN as u64));
    }

    pub fn reset(state: &mut Value) {
        state["offset"] = json!(0);
        state["shown"] = json!(PAGE);
    }

    pub fn jump(state: &mut Value, offset: &Value) {
        state["offset"] = offset.clone();
        state["shown"] = json!(PAGE);
    }

    pub fn title(&self, noun: &str) -> String {
        if self.start == 0 && self.end == self.total {
            format!("{} {noun}", self.total)
        } else {
            format!("{}\u{2013}{} of {} {noun}", self.start + 1, self.end, self.total)
        }
    }

    pub fn actions(&self, view: &mut ui::View) -> Vec<String> {
        let mut ids = vec![];
        if self.more() {
            ids.push(view.action("Show More", "more", Value::Null));
        } else if self.end < self.total {
            ids.push(view.action("Next Page", "jump", self.start + SPAN));
        }
        if self.start > 0 {
            ids.push(view.action("Previous Page", "jump", self.start.saturating_sub(SPAN)));
        }
        ids
    }
}

// ---------------------------------------------------------------- Screens and actions

/// Finishes a view that only changes when the user does something.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn with_toast(mut reply: Value, title: &str, message: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(title, message, success)["effects"].take();
    reply
}

/// A full screen that says what went wrong. Its actions are the caller's, Refresh among them.
pub fn trouble(heading: &str, reason: &str, action_ids: Vec<String>) -> Value {
    let markdown = format!(
        "# {}\n\n{}\n\nPress Refresh to try again.",
        ui::escape_markdown(heading),
        ui::escape_markdown(reason)
    );
    ui::node("Detail", json!({"markdown": markdown, "actionIds": action_ids}), vec![])
}

pub fn label(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

pub fn separator(kind: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![])
}

/// A link row, or plain text when the address is not one a browser should open.
pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => ui::node(
            &format!("{kind}.Metadata.Link"),
            json!({"title": title, "text": text, "target": target}),
            vec![],
        ),
        None => label(kind, title, text),
    }
}

pub fn tags<'a>(kind: &str, title: &str, texts: impl Iterator<Item = (&'a str, Option<&'a str>)>) -> Value {
    let children = texts
        .map(|(text, colour)| {
            let mut props = json!({"text": text});
            if let Some(colour) = colour {
                props["color"] = json!(colour);
            }
            ui::node(&format!("{kind}.Metadata.TagList.Item"), props, vec![])
        })
        .collect();
    ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), children)
}

/// Actions that mean the same in every extension of this lane.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied to clipboard").await,
        "settings" => ctx
            .host("host.settings.open", json!({"section": "extensions"}))
            .await
            .map(|_| sdk::unchanged()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_cannot_leave_the_cache() {
        for good in ["dotnet", "house-bold", "16.41.0", "1dot1dot1dot1"] {
            assert!(safe_name(good), "{good}");
        }
        for bad in ["", "..", "../x", "a/b", "a\\b", "c:x", ".hidden", "имя", &"x".repeat(200)] {
            assert!(!safe_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_window_grows_to_its_limit_and_then_steps() {
        let mut state = json!({});
        let first = Window::of(&state, 1500);
        assert_eq!((first.start, first.end, first.more()), (0, 96, true));
        for _ in 0..10 {
            Window::grow(&mut state);
        }
        let full = Window::of(&state, 1500);
        assert_eq!((full.end, full.more()), (480, false));
        let mut view = ui::View::default();
        assert_eq!(full.actions(&mut view).len(), 1);
        Window::jump(&mut state, &json!(1440));
        let last = Window::of(&state, 1500);
        assert_eq!((last.start, last.end, last.more()), (1440, 1500, false));
        assert_eq!(last.title("icons"), "1441\u{2013}1500 of 1500 icons");
        // A shorter result list than the remembered position starts again from the top.
        assert_eq!(Window::of(&state, 10).start, 0);
        assert_eq!(Window::of(&state, 0).end, 0);
    }

    #[test]
    fn unusable_links_become_text() {
        assert_eq!(link("Detail", "Home", "x", "javascript:alert(1)")["type"], "Detail.Metadata.Label");
        assert_eq!(link("Detail", "Home", "x", "https://a.org")["props"]["target"], "https://a.org/");
    }

    #[test]
    fn only_svg_files_are_accepted() {
        assert!(as_svg(b"<svg><path/></svg>\n".to_vec()).is_some());
        assert!(as_svg(b"<html>404</html>".to_vec()).is_none());
        assert!(as_svg(b"<svg><path d=".to_vec()).is_none());
        assert!(as_svg(vec![0xff, 0xfe]).is_none());
    }
}
