//! What the extensions of this lane share: values, feeds, times, navigation and rows.
//! It follows `games-info/src/shared.rs` of wave 14.
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fmt::Display,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};

// ---- Values from outside ----

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A number, also when the feed sends it as text.
pub fn int(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|n| n as i64))
        .or_else(|| value.as_str()?.trim().parse().ok())
}

/// One clean line of text from a string or a number; empty for anything else.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => ui::clean_line(text, 300),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// An identifier that is safe inside a URL path; empty for anything else.
pub fn id(value: &Value) -> String {
    let text = show(value);
    let safe = !text.is_empty() && text.len() <= 100 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    if safe { text } else { String::new() }
}

/// The first of these that says something.
pub fn first(options: &[String]) -> String {
    options.iter().find(|text| !text.is_empty()).cloned().unwrap_or_default()
}

/// 1234567 as "1,234,567".
fn grouped(number: i64) -> String {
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

pub fn count(number: usize, noun: &str) -> String {
    format!("{} {noun}{}", grouped(number as i64), if number == 1 { "" } else { "s" })
}

/// "nether_star" as "Nether star".
pub fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The address of a picture, which the app loads only over HTTPS.
pub fn picture(value: &Value) -> String {
    let raw = value.as_str().unwrap_or_default().trim();
    let secure = raw.strip_prefix("http://").map(|rest| format!("https://{rest}")).unwrap_or_else(|| raw.to_owned());
    web::safe_link(&secure).filter(|link| link.starts_with("https://")).unwrap_or_default()
}

/// An address with its query encoded.
pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    url::Url::parse_with_params(base, query).map(String::from).unwrap_or_default()
}

// ---- Feeds ----

/// How long a loaded page is reused, so that going back does not load it again.
pub const RECENT: Duration = Duration::from_secs(60);
pub const FRESH: Duration = Duration::ZERO;

pub fn age(fresh: bool) -> Duration {
    if fresh { FRESH } else { RECENT }
}

static CACHE: Mutex<BTreeMap<String, (Instant, Arc<Value>)>> = Mutex::new(BTreeMap::new());

/// Runs `load` unless its last success is younger than `max_age`. Failures are never kept.
pub async fn cached(
    key: &str,
    max_age: Duration,
    load: impl Future<Output = Result<Value, String>>,
) -> Result<Arc<Value>, String> {
    if let Ok(cache) = CACHE.lock() {
        if let Some((_, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < max_age) {
            return Ok(data.clone());
        }
    }
    let data = Arc::new(load.await?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key.to_owned(), (Instant::now(), data.clone()));
        while cache.len() > 80 {
            let oldest = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone());
            match oldest {
                Some(key) => cache.remove(&key),
                None => break,
            };
        }
    }
    Ok(data)
}

/// For services that take no credentials: a refusal means that they do not want this client.
pub async fn send(service: &str, request: web::Request) -> Result<web::Reply, String> {
    let reply = request.send().await?;
    match reply.status {
        401 | 403 | 428 => Err(format!(
            "{service} refused the request (HTTP {}). It may not allow apps to read this page.",
            reply.status
        )),
        404 => Err(format!("{service} could not find that")),
        _ => reply.success(),
    }
}

pub async fn get(service: &str, url: &str, max_age: Duration) -> Result<Arc<Value>, String> {
    cached(url, max_age, async { send(service, web::Request::get(url)).await?.json() }).await
}

/// Waits for the end of typing. A newer search cancels this one meanwhile.
pub async fn settle_typing() {
    tokio::time::sleep(Duration::from_millis(250)).await;
}

/// The JSON that a page carries in `<script id="…">` for its own scripts.
pub fn embedded<'a>(page: &'a [u8], id: &str) -> Option<&'a str> {
    let text = std::str::from_utf8(page).ok()?;
    let (_, after) = text.split_once(&format!("id=\"{id}\""))?;
    let (_, after) = after.split_once('>')?;
    after.split_once("</script>").map(|(raw, _)| raw)
}

// ---- Times ----

pub fn utc(raw: &str) -> Option<DateTime<Utc>> {
    let time = DateTime::parse_from_rfc3339(raw).or_else(|_| DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z"));
    time.ok().map(|t| t.with_timezone(&Utc))
}

pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// "Today", "Tomorrow", "Yesterday" or a date, with the year when it is another one.
pub fn day(date: NaiveDate, today: NaiveDate) -> String {
    match (date - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ if date.year() == today.year() => date.format("%a %-d %b").to_string(),
        _ => date.format("%a %-d %b %Y").to_string(),
    }
}

/// Day and clock time in the zone of `time`.
pub fn moment<Z: TimeZone>(time: &DateTime<Z>, today: NaiveDate) -> String
where
    Z::Offset: Display,
{
    format!("{} {}", day(time.date_naive(), today), time.format("%H:%M"))
}

/// The same for a UTC time, in the user's zone.
pub fn local_moment(time: DateTime<Utc>) -> String {
    moment(&time.with_timezone(&Local), today())
}

// ---- Navigation ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it.

pub enum Step {
    /// Draw the top screen. `auto` marks the refresh that the app makes by itself.
    Show { fresh: bool, auto: bool },
    Verb(String, Value),
    Done(Value),
}

const SHOW: Step = Step::Show { fresh: false, auto: false };

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

/// Leaves the top screen.
pub fn pop(state: &mut Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
        nav.pop();
    }
}

pub fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut());
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change.iter().filter(|(key, _)| !key.starts_with('$')) {
            screen[key.as_str()] = value.clone();
        }
    }
}

/// A choice from an earlier run, for example the league.
pub async fn remembered(ctx: &ExtensionContext, name: &str) -> String {
    let store = sdk::read_store(ctx, "choices").await.unwrap_or_default();
    ui::bounded(ui::text(&store, name), 100)
}

/// Handles everything that is the same in all extensions. `root` is the first screen.
/// Screens with a `q` key take the search text.
pub async fn step(
    ctx: &ExtensionContext,
    op: &str,
    payload: &Value,
    state: &mut Value,
    mut root: Value,
) -> Result<Step, String> {
    if op == "extension:run-command" || !state["nav"].is_array() {
        if root["q"].is_string() {
            root["q"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
        }
        *state = json!({"nav": [root]});
        return Ok(SHOW);
    }
    match op {
        "extension:search-text-changed" => {
            let text = json!(ui::bounded(ui::text(payload, "searchText"), 200));
            let nav = state["nav"].as_array_mut().map(Vec::as_mut_slice).unwrap_or_default();
            let depth = nav.len();
            // On a screen above the search the text waits until the user is back.
            match nav.iter().rposition(|screen| screen["q"].is_string()) {
                Some(at) => {
                    nav[at]["q"] = text;
                    nav[at]["pages"] = json!(1);
                    Ok(if at + 1 == depth { SHOW } else { Step::Done(sdk::unchanged()) })
                }
                None => Ok(Step::Done(sdk::unchanged())),
            }
        }
        "extension:load-more" => {
            let pages = int(&top(state)["pages"]).unwrap_or(1).clamp(1, 1000) + 1;
            change_top(state, &json!({"pages": pages}));
            Ok(SHOW)
        }
        "extension:refresh-session" if state["live"] == true => Ok(Step::Show { fresh: true, auto: true }),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(SHOW) };
            act(ctx, payload, state, verb, data).await
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: String, data: Value) -> Result<Step, String> {
    match verb.as_str() {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
        "settings" => {
            let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
            ui::checked(reply, "Tezbar could not open its settings")?;
            Ok(Step::Done(sdk::unchanged()))
        }
        "refresh" => Ok(Step::Show { fresh: true, auto: false }),
        "back" => {
            pop(state);
            Ok(SHOW)
        }
        "push" => {
            if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 32) {
                nav.push(data);
            }
            Ok(SHOW)
        }
        "set" => {
            change_top(state, &data);
            if let (Some(key), Some(value)) = (data["$key"].as_str(), payload["formValues"]["value"].as_str()) {
                let value = ui::bounded(value, 100);
                change_top(state, &json!({key: value}));
                if let Some(name) = data["$save"].as_str().map(str::to_owned) {
                    // The choice counts for this screen even if it cannot be kept.
                    let _ = sdk::update_store(ctx, "choices", move |store| {
                        store[name.as_str()] = json!(value);
                        Ok(())
                    })
                    .await;
                }
            }
            Ok(SHOW)
        }
        _ => Ok(Step::Verb(verb, data)),
    }
}

/// A dropdown that stores the choice under `key` of the current screen. With `save` the choice
/// is also the default of the next run.
pub fn choice(
    view: &mut ui::View,
    tooltip: &str,
    selected: &str,
    key: &str,
    save: Option<&str>,
    options: &[(String, String)],
) -> Value {
    let action = view.callback("set", json!({"$key": key, "$save": save, "pages": 1}));
    ui::node(
        "List.Dropdown",
        json!({"tooltip": tooltip, "value": selected, "actionId": action}),
        options
            .iter()
            .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
            .collect(),
    )
}

pub fn pairs(options: &[(&str, &str)]) -> Vec<(String, String)> {
    options.iter().map(|(value, title)| ((*value).to_owned(), (*title).to_owned())).collect()
}

/// Completes a screen: Back and search behaviour.
pub fn finish(state: &mut Value, view: ui::View, title: &str, root: Value) -> Value {
    finish_live(state, view, title, root, false)
}

/// The same for a screen that is drawn again at every automatic refresh while it is `live`.
pub fn finish_live(state: &mut Value, mut view: ui::View, title: &str, mut root: Value, live: bool) -> Value {
    state["live"] = json!(live);
    let nav = list(&state["nav"]);
    let searchable = nav.last().is_some_and(|screen| screen["q"].is_string());
    let rows = root["type"] == "List" || root["type"] == "Grid";
    if rows && searchable {
        root["props"]["__hasServerSearch"] = json!(true);
        root["props"]["filtering"] = json!(false);
        root["props"]["searchText"] = nav.last().map(|screen| screen["q"].clone()).unwrap_or_default();
    }
    if nav.len() > 1 {
        if rows && !searchable && nav.iter().any(|screen| screen["q"].is_string()) {
            // The search field keeps its text when a new screen opens. Left alone the app
            // would hide the rows of this screen that do not contain it.
            root["props"]["__hasServerSearch"] = json!(true);
            root["props"]["filtering"] = json!(false);
        }
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, title, root)
}

/// The answer when a screen could not be loaded. An automatic refresh keeps what is on screen.
pub fn failed(state: &mut Value, auto: bool, title: &str, reason: &str, page: &str) -> Value {
    if auto {
        return sdk::unchanged();
    }
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if !page.is_empty() {
        actions.push(view.action("Open in Browser", "open", page));
    }
    notice(state, view, title, reason, &actions, None)
}

/// A screen with one message and no rows.
pub fn notice(
    state: &mut Value,
    view: ui::View,
    title: &str,
    text: &str,
    actions: &[String],
    dropdown: Option<Value>,
) -> Value {
    let mut props = json!({"actionIds": actions});
    if let Some(dropdown) = dropdown {
        props["searchBarAccessory"] = dropdown;
    }
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root)
}

/// Says that a setting is missing or wrong, and how to change it.
pub fn setup(state: &mut Value, title: &str, text: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.action("Open Settings", "settings", Value::Null), view.action("Refresh", "refresh", Value::Null)];
    notice(state, view, title, text, &actions, None)
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, detail: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": detail, "buttons": ["Cancel", button], "type": "warning",
    });
    let reply = ctx.host("host.dialog.confirm", ask).await?;
    Ok(reply == true || reply["response"] == 1 || reply["confirmed"] == true)
}

// ---- Rows ----

pub fn row(key: &str, title: &str, subtitle: &str, icon: &str, accessories: &[String], actions: &[String]) -> Value {
    let shown: Vec<Value> =
        accessories.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    let mut props = json!({
        "id": key, "title": title, "subtitle": subtitle, "accessories": shown, "actionIds": actions,
    });
    if !icon.is_empty() {
        props["icon"] = json!(icon);
    }
    ui::node("List.Item", props, vec![])
}

/// Words that find a row although it does not show them.
pub fn keywords(mut row: Value, words: &[String]) -> Value {
    row["props"]["keywords"] = json!(words.iter().filter(|word| !word.is_empty()).collect::<Vec<_>>());
    row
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

pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    Some(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": text, "target": target}), vec![]))
}

/// Puts a panel next to a row of a list with `isShowingDetail`.
pub fn with_detail(mut row: Value, markdown: &str, rows: Vec<Value>) -> Value {
    let props = if markdown.is_empty() { json!({}) } else { json!({"markdown": markdown}) };
    let mut detail = ui::node("List.Item.Detail", props, vec![]);
    detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    row["children"] = json!([detail]);
    row
}

pub fn detail(markdown: &str, actions: &[String], rows: Vec<Value>) -> Value {
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    if !rows.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), rows);
    }
    root
}

/// The joined parts that say something.
pub fn joined(parts: &[String], between: &str) -> String {
    parts.iter().filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join(between)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn times_follow_the_zone_and_the_day() {
        let start = utc("2026-12-26T20:00:00Z").unwrap();
        let almaty = start.with_timezone(&FixedOffset::east_opt(5 * 3600).unwrap());
        assert_eq!(moment(&almaty, date("2026-12-26")), "Tomorrow 01:00");
        assert_eq!(moment(&almaty, date("2027-01-20")), "Sun 27 Dec 2026 01:00");
        assert_eq!(utc("2026-11-20T19:30:00+0000"), utc("2026-11-20T19:30:00Z"));
        assert_eq!(utc("soon"), None);
    }

    #[test]
    fn ids_cannot_change_the_address() {
        assert_eq!(id(&json!(9825)), "9825");
        assert_eq!(id(&json!("l1_match-9")), "l1_match-9");
        for bad in [json!("../x"), json!("1?a=b"), json!(""), json!(null), json!("1".repeat(300)), json!("9 8")] {
            assert_eq!(id(&bad), "", "{bad}");
        }
    }

    #[test]
    fn numbers_and_pictures() {
        assert_eq!((grouped(0), grouped(999), grouped(-1234567)), ("0".into(), "999".into(), "-1,234,567".into()));
        assert_eq!(count(1, "goal"), "1 goal");
        assert_eq!(picture(&json!("http://a.example/x.png")), "https://a.example/x.png");
        assert_eq!(picture(&json!("file:///c:/x.png")), "");
        assert_eq!(capital("élan"), "Élan");
        assert_eq!(joined(&["a".into(), "".into(), "ж".into()], ", "), "a, ж");
    }

    #[test]
    fn page_data_is_found_or_not() {
        let page = "<p id=\"x\"></p><script id=\"data\" type=\"application/json\">{\"a\":\"ж\"}</script>";
        assert_eq!(embedded(page.as_bytes(), "data"), Some("{\"a\":\"ж\"}"));
        for broken in ["", "<script id=\"data\"", "<script id=\"data\">{}"] {
            assert_eq!(embedded(broken.as_bytes(), "data"), None);
        }
        assert_eq!(embedded(&[0xff], "data"), None);
    }

    #[tokio::test]
    async fn only_successes_are_reused() {
        let key = "test:only-successes";
        assert!(cached(key, RECENT, async { Err("down".into()) }).await.is_err());
        assert_eq!(*cached(key, RECENT, async { Ok(json!(1)) }).await.unwrap(), json!(1));
        assert_eq!(*cached(key, RECENT, async { Ok(json!(2)) }).await.unwrap(), json!(1));
        assert_eq!(*cached(key, FRESH, async { Ok(json!(3)) }).await.unwrap(), json!(3));
    }
}
