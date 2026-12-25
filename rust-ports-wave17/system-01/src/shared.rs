//! What the extensions of this lane share: values from outside, a stack of screens, rows and forms.
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

/// Rows drawn at once. A longer list is narrowed by typing.
pub const PAGE: usize = 100;

// ---- Values from outside ----

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Marks that hide text or reorder it, and can disguise a name.
fn hides(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// One clean line of at most 300 bytes.
pub fn line(text: &str) -> String {
    let kept: String = text.chars().take(1200).filter(|c| !hides(*c)).collect();
    ui::clean_line(&kept, 300)
}

/// One clean line from a string or a number; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => line(text),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

pub fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// "1 item", "2 items"
pub fn count(number: usize, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{number} {one}s") }
}

/// Whether every typed word occurs in one of the texts.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let all = texts.join(" ").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

pub fn preference(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

/// A key that goes into a header or an address, or nothing when it is missing or cannot be one.
pub fn key(payload: &Value, name: &str) -> Option<String> {
    Some(preference(payload, name)).filter(|key| !key.is_empty() && key.len() <= 4096 && key.bytes().all(|b| (0x21..=0x7e).contains(&b)))
}

/// A moment as services write it. One without a time zone is UTC.
pub fn moment(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    let read = |text: &str| DateTime::parse_from_rfc3339(text).ok().map(|at| at.with_timezone(&Utc));
    read(text).or_else(|| read(&format!("{text}Z")))
}

/// "3 hours ago"
pub fn ago(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(at) = at else { return String::new() };
    let seconds = now.signed_duration_since(at).num_seconds().max(0);
    let units = [(31_536_000, "year"), (2_592_000, "month"), (604_800, "week"), (86_400, "day"), (3600, "hour"), (60, "minute")];
    match units.into_iter().find(|(length, _)| seconds >= *length) {
        Some((length, unit)) => format!("{} ago", count(usize::try_from(seconds / length).unwrap_or(usize::MAX), unit)),
        None => "just now".into(),
    }
}

/// "1.5 GB", in steps of 1024.
pub fn size(bytes: u64) -> String {
    let units = [(1u64 << 40, "TB"), (1 << 30, "GB"), (1 << 20, "MB"), (1 << 10, "KB")];
    let Some((unit, name)) = units.into_iter().find(|(unit, _)| bytes >= *unit) else { return format!("{bytes} B") };
    let hundredths = (u128::from(bytes) * 100 + u128::from(unit) / 2) / u128::from(unit);
    let text = format!("{}.{:02}", hundredths / 100, hundredths % 100);
    format!("{} {name}", text.trim_end_matches('0').trim_end_matches('.'))
}

/// A short mark of a text, to notice that it changed. Never shown and never saved.
pub fn mark(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

// ---- Answers kept for a while ----

type Kept = BTreeMap<String, (Instant, Arc<Value>)>;
static CACHE: Mutex<Kept> = Mutex::new(BTreeMap::new());

/// Runs `load` unless it succeeded in the last minutes. Failures are never kept.
pub async fn cached(key: &str, fresh: bool, load: impl Future<Output = Result<Value, String>>) -> Result<Arc<Value>, String> {
    const RECENT: Duration = Duration::from_secs(300);
    if !fresh {
        if let Ok(cache) = CACHE.lock() {
            if let Some((_, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < RECENT) {
                return Ok(data.clone());
            }
        }
    }
    let data = Arc::new(load.await?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|_, (at, _)| at.elapsed() < RECENT);
        if cache.len() >= 40 {
            cache.clear();
        }
        cache.insert(key.to_owned(), (Instant::now(), data.clone()));
    }
    Ok(data)
}

/// Drops every kept answer, because something was changed.
pub fn forget() {
    if let Ok(mut cache) = CACHE.lock() {
        cache.clear();
    }
}

/// A cache key that keeps the answers for one account apart from those for another.
pub fn account_key(token: &str, rest: &str) -> String {
    format!("{} {rest}", mark(token))
}

// ---- Screens ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Every list has a
// `q`, the text typed in it. The rows are narrowed here and not by the app, so text typed on one
// screen never hides the rows of another. A screen with `remote` gets its rows already searched.

pub enum Step {
    Show { fresh: bool },
    Verb(String, Value),
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

pub fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut()).and_then(Value::as_object_mut);
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change {
            screen.insert(key.clone(), value.clone());
        }
    }
}

pub fn push(state: &mut Value, screen: Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 60) {
        nav.push(screen);
    }
}

pub fn pop(state: &mut Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
        nav.pop();
    }
}

/// Handles everything that is the same in all extensions. `root` is the first screen.
pub async fn step(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value, root: Value) -> Result<Step, String> {
    let show = |fresh| Ok(Step::Show { fresh });
    if matches!(op, "extension:dispose-session" | "extension:refresh-session") {
        return Ok(Step::Done(sdk::unchanged()));
    }
    if op == "extension:run-command" || !state["nav"].is_array() {
        *state = json!({"nav": [root]});
        return show(false);
    }
    match op {
        "extension:search-text-changed" => {
            // Waits for a pause in typing; a newer text cancels this call.
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !top(state)["q"].is_string() {
                return Ok(Step::Done(sdk::unchanged()));
            }
            change_top(state, &json!({"q": ui::bounded(ui::text(payload, "searchText"), 1000)}));
            show(false)
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(false) };
            match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
                "refresh" => show(true),
                "settings" => open_settings(ctx).await.map(Step::Done),
                "back" => {
                    pop(state);
                    show(false)
                }
                "push" => {
                    push(state, data);
                    show(false)
                }
                _ => Ok(Step::Verb(verb, data)),
            }
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

/// Leaves only the rows that contain the typed words.
fn narrow(children: &mut Vec<Value>, query: &str) {
    children.retain_mut(|child| {
        if child["type"] == "List.Section" {
            let Some(rows) = child["children"].as_array_mut() else { return false };
            narrow(rows, query);
            return !rows.is_empty();
        }
        let props = &child["props"];
        let mut texts = vec![ui::text(props, "title"), ui::text(props, "subtitle")];
        texts.extend(list(&props["keywords"]).iter().filter_map(Value::as_str));
        texts.extend(list(&props["accessories"]).iter().filter_map(|note| note["text"].as_str()));
        child["type"] != "List.Item" || matches(query, &texts)
    });
}

/// Leaves the first rows and says how many there are.
fn cut(children: &mut Vec<Value>) {
    let (mut seen, mut total) = (0, 0);
    children.retain_mut(|child| {
        let rows = child["children"].as_array().map_or(0, Vec::len);
        let count = if child["type"] == "List.Section" { rows } else { 1 };
        let room = PAGE.saturating_sub(seen);
        total += count;
        seen += count.min(room);
        if child["type"] == "List.Section" {
            if let Some(rows) = child["children"].as_array_mut() {
                rows.truncate(room);
            }
        }
        room > 0
    });
    if total > PAGE {
        children.push(row("more-rows", &format!("The first {PAGE} of {total} are shown"), "Type to find the others", "", &[], &[]));
    }
}

fn used(node: &Value, ids: &mut HashSet<String>) {
    let shown = list(&node["props"]["actionIds"]).iter().filter_map(Value::as_str).map(str::to_owned);
    ids.extend(shown);
    list(&node["children"]).iter().for_each(|child| used(child, ids));
}

/// Completes a screen: Back, how it reacts to typing, and only as many rows as fit.
pub fn finish(state: &mut Value, mut view: View, title: &str, mut root: Value) -> Value {
    let screen = top(state);
    let deep = list(&state["nav"]).len() > 1;
    if let (true, Some(query)) = (root["type"] == "List", screen["q"].as_str()) {
        let general = root["props"]["actionIds"].clone();
        if let Some(rows) = root["children"].as_array_mut() {
            let some = !rows.is_empty();
            if screen["remote"] != true {
                narrow(rows, query);
            }
            cut(rows);
            if some && rows.is_empty() {
                let props = json!({"title": "No Results", "description": "Nothing here contains the typed text.", "actionIds": general});
                rows.push(ui::node("List.EmptyView", props, vec![]));
            }
        }
        root["props"]["filtering"] = json!(false);
        root["props"]["__hasServerSearch"] = json!(true);
        root["props"]["searchText"] = json!(query);
    }
    let mut ids = HashSet::new();
    used(&root, &mut ids);
    view.actions.retain(|action| {
        let id = ui::text(action, "id");
        let keep = ids.contains(id);
        if !keep {
            view.routes.remove(id);
        }
        keep
    });
    if deep {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, title, root)
}

/// A screen with one message and no rows.
pub fn notice(state: &mut Value, view: View, title: &str, text: &str, actions: &[String]) -> Value {
    let root = ui::node("List", json!({"actionIds": actions}), vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root)
}

/// The answer when a screen could not be loaded.
pub fn failed(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if reason.contains("settings") {
        actions.insert(0, view.action("Open Settings", "settings", Value::Null));
    }
    notice(state, view, title, reason, &actions)
}

/// The screen when something has to be entered in the settings first.
pub fn setup(state: &mut Value, title: &str, text: &str) -> Value {
    let mut view = View::default();
    let actions = [view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    notice(state, view, title, text, &actions)
}

/// The reply with a notice on top.
pub fn say(mut reply: Value, title: &str, success: bool) -> Value {
    let effects = ui::toast(title, "", success)["effects"].take();
    if let Some(reply) = reply.as_object_mut() {
        reply.insert("effects".into(), effects);
    }
    reply
}

// ---- Rows and actions ----

pub fn row(id: &str, title: &str, subtitle: &str, icon: &str, notes: &[String], actions: &[String]) -> Value {
    let notes: Vec<Value> = notes.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    let mut props = json!({"id": id, "title": title, "subtitle": subtitle, "accessories": notes, "actionIds": actions});
    if !icon.is_empty() {
        props["icon"] = json!(icon);
    }
    ui::node("List.Item", props, vec![])
}

/// Colours the icon of a row made here.
pub fn tint(row: &mut Value, color: &str) {
    let icon = row["props"]["icon"].take();
    row["props"]["icon"] = json!({"source": icon, "tintColor": color});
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

/// Several short texts under one title in a metadata panel.
pub fn tags(kind: &str, title: &str, texts: &[String]) -> Value {
    let tag = |text: &String| ui::node(&format!("{kind}.Metadata.TagList.Item"), json!({"text": text}), vec![]);
    ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), texts.iter().map(tag).collect())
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

/// A code block that text containing back-ticks cannot leave.
pub fn fence(language: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest.max(2) + 1);
    format!("{ticks}{language}\n{}\n{ticks}", text.trim_end())
}

/// Makes the action added last look dangerous.
pub fn danger(view: &mut View) {
    if let Some(action) = view.actions.last_mut() {
        action["style"] = json!("destructive");
    }
}

/// Gives the action added last a keyboard shortcut; `cmd` means Ctrl outside macOS.
pub fn shortcut(view: &mut View, modifiers: &[&str], key: &str) {
    let own = |name: &&str| if *name == "cmd" && !cfg!(target_os = "macos") { "ctrl".to_owned() } else { (*name).to_owned() };
    let modifiers: Vec<String> = modifiers.iter().map(own).collect();
    if let Some(action) = view.actions.last_mut() {
        action["shortcut"] = json!({"modifiers": modifiers, "key": key});
    }
}

/// What macOS and Windows call showing a file in its folder.
pub const REVEAL: &str = if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in Explorer" };

// ---- Forms ----

pub fn field(kind: &str, id: &str, title: &str, value: &str, placeholder: &str) -> Value {
    ui::node(&format!("Form.{kind}"), json!({"id": id, "title": title, "defaultValue": value, "placeholder": placeholder}), vec![])
}

pub fn required(mut field: Value) -> Value {
    field["props"]["required"] = json!(true);
    field
}

pub fn remark(title: &str, text: &str) -> Value {
    ui::node("Form.Description", json!({"title": title, "text": text}), vec![])
}

pub fn form(actions: &[String], fields: Vec<Value>) -> Value {
    ui::node("Form", json!({"actionIds": actions}), fields)
}

/// Replaces what is typed in a text field. The app does it only while the field still holds
/// `shown`, so newer typing wins.
pub fn replace_text(field: &mut Value, shown: &str, value: &str) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let props = &mut field["props"];
    props["value"] = json!(value);
    props["replacementBase"] = json!(shown);
    props["replacementId"] = json!(format!("r-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
}

/// A callback whose id never changes. A text field sends one for every key press, and a new id
/// for each drawing would lose the presses that cross with it.
pub fn fixed(view: &mut View, verb: &str) -> String {
    view.routes.insert(verb.to_owned(), json!({"verb": verb, "data": null}));
    verb.to_owned()
}

/// What was entered in a field, as it was typed.
pub fn typed<'a>(payload: &'a Value, id: &str) -> &'a str {
    ui::text(&payload["formValues"], id)
}

/// What was entered in a field of one line, trimmed.
pub fn entered(payload: &Value, id: &str) -> String {
    ui::bounded(typed(payload, id), 8000).trim().to_owned()
}

/// The one file chosen in a file field.
pub fn picked(payload: &Value, id: &str) -> Option<String> {
    let value = &payload["formValues"][id];
    let path = value.as_str().or_else(|| value[0].as_str())?;
    (!path.is_empty()).then(|| path.to_owned())
}

// ---- Host calls ----

pub async fn effect(ctx: &ExtensionContext, method: &str, params: Value) -> CoreResult {
    ui::checked(ctx.host(method, params).await?, "Tezbar could not do that")?;
    Ok(sdk::unchanged())
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    effect(ctx, "host.settings.open", json!({"section": "extensions"})).await
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": title, "detail": detail, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

/// The path of an installed application, by its identifier on macOS or by its name.
fn among(apps: &Value, bundle: &str, names: &[&str]) -> Option<String> {
    let fits = |app: &&Value| {
        let name = ui::text(app, "name").trim();
        let named = |wanted: &&str| {
            // Windows adds "(user)" when a program is installed for one person.
            let rest = name.get(..wanted.len()).filter(|start| start.eq_ignore_ascii_case(wanted)).map(|_| &name[wanted.len()..]);
            rest.is_some_and(|rest| rest.is_empty() || rest.to_lowercase() == " (user)")
        };
        app["bundleId"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(bundle)) || names.iter().any(named)
    };
    let found: Vec<&str> = list(apps).iter().filter(fits).filter_map(|app| app["path"].as_str()).filter(|path| !path.is_empty()).collect();
    found.iter().find(|path| !path.starts_with("shell:")).or(found.first()).map(|path| (*path).to_owned())
}

pub async fn application(ctx: &ExtensionContext, bundle: &str, names: &[&str]) -> Option<String> {
    let apps = cached("apps", false, ctx.host("host.apps.list", json!({}))).await.ok()?;
    among(&apps, bundle, names)
}

pub async fn vs_code(ctx: &ExtensionContext) -> Option<String> {
    application(ctx, "com.microsoft.VSCode", &["Visual Studio Code", "VS Code"]).await
}

/// Opens a file, a folder or an address with a certain application.
pub async fn open_with(ctx: &ExtensionContext, app: &str, target: &str) -> CoreResult {
    effect(ctx, "host.shell.openWithApp", json!({"path": target, "appPath": app})).await
}

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation stopped unexpectedly")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_outside_becomes_one_short_line() {
        assert_eq!(show(&json!("a\u{202e}b\nc")), "ab c");
        assert_eq!((show(&json!(7)), show(&json!({"a": 1}))), ("7".into(), String::new()));
        assert!(show(&json!("Кайрат ⚽ ".repeat(500))).len() <= 300);
        assert_eq!(clip("Привет, мир", 6), "Привет…");
        assert!(matches("дюн 2021", &["Дюна", "2021"]) && !matches("dune 1984", &["Dune"]) && matches("", &[]));
    }

    #[test]
    fn times_and_sizes_read_well() {
        let now = moment("2026-01-10T12:00:00Z").unwrap();
        for (at, expected) in [
            ("2026-01-10T11:59:30Z", "just now"),
            ("2026-01-10T11:59:00", "1 minute ago"),
            ("2026-01-08T12:00:00+00:00", "2 days ago"),
            ("2027-01-01T00:00:00Z", "just now"),
            ("2020-01-10T12:00:00.123Z", "6 years ago"),
            ("yesterday", ""),
        ] {
            assert_eq!(ago(moment(at), now), expected, "{at}");
        }
        for (bytes, expected) in [(0, "0 B"), (1023, "1023 B"), (1024, "1 KB"), (1536, "1.5 KB"), (1_610_612_736, "1.5 GB"), (u64::MAX, "16777216 TB")] {
            assert_eq!(size(bytes), expected);
        }
    }

    #[test]
    fn code_blocks_hold_text_with_back_ticks() {
        assert_eq!(fence("json", "a\n"), "```json\na\n```");
        assert_eq!(fence("", "x ```` y"), "`````\nx ```` y\n`````");
    }

    fn drawn(query: &str, rows: usize) -> (Value, Value) {
        let mut state = json!({"nav": [{"s": "x"}, {"s": "y", "q": query}]});
        let mut view = View::default();
        let rows = (0..rows).map(|n| row(&n.to_string(), &format!("Row {n}"), "", "", &[], &[view.action("Go", "go", n)])).collect();
        let root = ui::node("List", json!({}), vec![ui::section("S", rows)]);
        (finish(&mut state, view, "T", root), state)
    }

    #[test]
    fn lists_are_narrowed_and_cut() {
        let (view, state) = drawn("", 250);
        assert_eq!(view["root"]["children"][0]["children"].as_array().unwrap().len(), PAGE);
        assert_eq!(view["root"]["children"][1]["props"]["title"], "The first 100 of 250 are shown");
        // Only what is on screen can be pressed: one action for each row, and Back.
        assert_eq!((view["actions"].as_array().unwrap().len(), state["actions"].as_object().unwrap().len()), (PAGE, PAGE + 1));
        let (view, _) = drawn("row 24", 250);
        // 24, 124, 224 and 240 to 249.
        assert_eq!(view["root"]["children"][0]["children"].as_array().unwrap().len(), 13);
        assert_eq!(drawn("nothing", 3).0["root"]["children"][0]["props"]["title"], "No Results");
        assert_eq!(view["root"]["props"]["searchText"], "row 24");
    }

    #[test]
    fn programs_are_found_by_identifier_or_name() {
        let apps = json!([
            {"name": "VLC", "path": "shell:AppsFolder\\VLC"},
            {"name": "VLC", "path": "/Applications/VLC.app"},
            {"name": "Visual Studio Code (User)", "path": "/code"},
            {"name": "Плеер", "path": "/p", "bundleId": "org.player"},
            {"name": "Visual Studio Code Notes", "path": "/notes"},
        ]);
        assert_eq!(among(&apps, "x", &["VLC"]).as_deref(), Some("/Applications/VLC.app"));
        assert_eq!(among(&apps, "org.player", &["П"]).as_deref(), Some("/p"));
        assert_eq!(among(&apps, "x", &["Visual Studio Code"]).as_deref(), Some("/code"));
        assert_eq!((among(&json!(null), "x", &["VLC"]), among(&apps, "x", &["None"])), (None, None));
    }
}
