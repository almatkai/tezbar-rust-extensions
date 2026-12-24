//! What the media extensions share: values from outside, page loading, screens and rows.
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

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
            root["q"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
        }
        *state = json!({"field": root["q"], "nav": [root]});
        return show(false);
    }
    match op {
        "extension:search-text-changed" => {
            // Waits for a pause in typing; a newer text cancels this call.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let field = ui::bounded(ui::text(payload, "searchText"), 200);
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

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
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

pub async fn choose(ctx: &ExtensionContext, key: &'static str, value: Value) -> CoreResult {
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
pub fn tags(title: &str, texts: &[String]) -> Option<Value> {
    let items: Vec<Value> =
        texts.iter().take(30).map(|text| ui::node("Detail.Metadata.TagList.Item", json!({"text": text}), vec![])).collect();
    (!items.is_empty()).then(|| ui::node("Detail.Metadata.TagList", json!({"title": title}), items))
}

pub fn link_row(title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    let text = if text.is_empty() { target.as_str() } else { text };
    Some(ui::node("Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![]))
}

/// A page of markdown with a metadata panel.
pub fn detail(markdown: &str, metadata: Vec<Value>, actions: &[String]) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if !metadata.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), metadata);
    }
    root
}

// ---- Files ----

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().unwrap_or_default();
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
}

/// A file name without characters or device names that Windows refuses.
pub fn file_stem(title: &str) -> String {
    let kept: String = title
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if "<>:\"/\\|?*".contains(c) { ' ' } else { c })
        .collect();
    let stem = ui::clean_line(&visible(&kept, 400), 120);
    let stem = stem.trim_matches(['.', ' ']);
    if stem.is_empty() { "poster".into() } else { format!("{stem} poster") }
}

/// Writes a new file and never replaces one that is there.
pub fn save_new(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("The download folder cannot be used: {e}"))?;
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(|e| format!("The download folder cannot be written to: {e}"))?;
    temp.write_all(bytes).map_err(|e| format!("The file could not be saved: {e}"))?;
    for attempt in 1..500 {
        let suffix = if attempt == 1 { String::new() } else { format!(" ({attempt})") };
        let target = folder.join(format!("{stem}{suffix}.{extension}"));
        match temp.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.file,
            Err(error) => return Err(format!("The file could not be saved: {}", error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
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
    fn saved_files_get_safe_new_names() {
        assert_eq!(file_stem("Law & Order: UK / *"), "Law & Order UK poster");
        assert_eq!(file_stem("..."), "poster");
        let folder = tempfile::tempdir().unwrap();
        let first = save_new(folder.path(), "a", "jpg", b"1").unwrap();
        let second = save_new(folder.path(), "a", "jpg", b"2").unwrap();
        assert_eq!(second.file_name().unwrap().to_str(), Some("a (2).jpg"));
        assert_eq!(std::fs::read(first).unwrap(), b"1");
    }
}
