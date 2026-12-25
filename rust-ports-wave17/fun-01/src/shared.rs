//! What the extensions of this lane share: values, feeds, times, navigation and rows.
//! Feeds and navigation follow `games-info/src/shared.rs` of wave 14.
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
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

/// One clean line of text from a string or a number; empty for anything else. 30.0 becomes "30".
pub fn show(value: &Value) -> String {
    match value {
        Value::String(text) => ui::clean_line(text, 1000),
        Value::Number(number) if number.as_f64().is_some_and(|n| number.is_f64() && n.fract() == 0.0 && n.abs() < 1e15) => {
            format!("{:.0}", number.as_f64().unwrap_or(0.0))
        }
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// The first `max` characters, with an ellipsis if something was cut.
pub fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}\u{2026}", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// 1234567 as "1,234,567".
pub fn grouped(number: i64) -> String {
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

/// The address of a picture, which the app loads only over HTTPS.
pub fn picture(value: &Value) -> String {
    value.as_str().and_then(web::safe_link).filter(|link| link.starts_with("https://")).unwrap_or_default()
}

/// An address with its query encoded.
pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    url::Url::parse_with_params(base, query).map(String::from).unwrap_or_default()
}

/// A time such as "2026-12-25T01:15Z", which has no seconds, or a complete one.
pub fn utc(raw: &str) -> Option<DateTime<Utc>> {
    let short = || NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%MZ").ok().map(|time| time.and_utc());
    DateTime::parse_from_rfc3339(raw).ok().map(|time| time.with_timezone(&Utc)).or_else(short)
}

/// The time in the user's zone; empty if there is none.
pub fn local(raw: &Value, format: &str) -> String {
    raw.as_str().and_then(utc).map(|time| time.with_timezone(&Local).format(format).to_string()).unwrap_or_default()
}

// ---- Feeds ----

pub const FRESH: Duration = Duration::ZERO;
const RECENT: Duration = Duration::from_secs(60);

/// How long a loaded page is reused, so that going back does not load it again.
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
        while cache.len() > 120 {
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
        401 | 403 => Err(format!(
            "{service} refused the request (HTTP {}). It may not allow apps to read this page.",
            reply.status
        )),
        404 => Err(format!("{service} could not find that")),
        _ => reply.success(),
    }
}

// ---- Host ----

pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(|_| ())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"});
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

/// Adds a notice to a reply that also changes the view.
pub fn with_notice(mut reply: Value, text: &str, success: bool) -> Value {
    reply["effects"] =
        json!([{"kind": "toast", "style": if success { "success" } else { "failure" }, "title": text, "message": ""}]);
    reply
}

// ---- Navigation ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it.

pub enum Step {
    /// Draw the top screen; `true` asks for new data.
    Show(bool),
    /// An action that only the extension knows.
    Other,
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut());
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change.iter().filter(|(key, _)| !key.starts_with('$')) {
            screen[key.as_str()] = value.clone();
        }
    }
}

/// A choice from an earlier run; `Null` if there is none.
pub async fn kept(ctx: &ExtensionContext, name: &str) -> Value {
    sdk::read_store(ctx, "choices").await.unwrap_or_default()[name].take()
}

pub async fn remembered(ctx: &ExtensionContext, name: &str) -> String {
    ui::bounded(kept(ctx, name).await.as_str().unwrap_or_default(), 100)
}

/// Keeps choices for the next run. They count for this one even if they cannot be kept.
pub async fn remember(ctx: &ExtensionContext, choices: Map<String, Value>) {
    let _ = sdk::update_store(ctx, "choices", move |store| {
        if let Some(store) = store.as_object_mut() {
            store.extend(choices);
        }
        Ok(())
    })
    .await;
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
        return Ok(Step::Show(false));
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
                    Ok(if at + 1 == depth { Step::Show(false) } else { Step::Done(sdk::unchanged()) })
                }
                None => Ok(Step::Done(sdk::unchanged())),
            }
        }
        "extension:load-more" => {
            let pages = int(&top(state)["pages"]).unwrap_or(1).clamp(1, 1000) + 1;
            change_top(state, &json!({"pages": pages}));
            Ok(Step::Show(false))
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return Ok(Step::Show(false)) };
            act(ctx, payload, state, verb, data).await
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: String, data: Value) -> Result<Step, String> {
    match verb.as_str() {
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
        "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
        "paste" => {
            paste(ctx, data.as_str().unwrap_or_default()).await?;
            Ok(Step::Done(ui::hud("Pasted")))
        }
        "settings" => open_settings(ctx).await.map(Step::Done),
        "refresh" => Ok(Step::Show(true)),
        "back" => {
            if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
                nav.pop();
            }
            Ok(Step::Show(false))
        }
        "push" => {
            if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 32) {
                nav.push(data);
            }
            Ok(Step::Show(false))
        }
        "set" => {
            change_top(state, &data);
            let mut keep = data["$keep"].as_object().cloned().unwrap_or_default();
            if let (Some(key), Some(value)) = (data["$key"].as_str(), payload["formValues"]["value"].as_str()) {
                let value = ui::bounded(value, 100);
                change_top(state, &json!({key: value}));
                if let Some(name) = data["$save"].as_str() {
                    keep.insert(name.to_owned(), json!(value));
                }
            }
            if !keep.is_empty() {
                remember(ctx, keep).await;
            }
            Ok(Step::Show(false))
        }
        _ => Ok(Step::Other),
    }
}

const PAGE: usize = 100;

/// How many of `total` rows the current screen shows, and the `pagination` property for it.
pub fn page(state: &Value, total: usize) -> (usize, Value) {
    let shown = PAGE * int(&top(state)["pages"]).unwrap_or(1).clamp(1, 1000) as usize;
    (shown, json!({"hasMore": shown < total, "pageSize": PAGE}))
}

/// Every word of the search has to appear somewhere in the text.
pub fn matches(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| text.contains(word))
}

/// A dropdown whose choice is handled by the `set` verb with `data`.
pub fn menu<'a>(
    view: &mut ui::View,
    tooltip: &str,
    selected: &str,
    data: Value,
    options: impl Iterator<Item = (&'a str, &'a str)>,
) -> Value {
    let menu = view.dropdown(tooltip, selected, "set", options);
    if let Some(route) = menu["props"]["actionId"].as_str().and_then(|id| view.routes.get_mut(id)) {
        *route = json!({"verb": "set", "data": data});
    }
    menu
}

/// Completes a screen: Back and search behaviour.
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value) -> Value {
    let nav = list(&state["nav"]);
    let searchable = nav.last().is_some_and(|screen| screen["q"].is_string());
    if root["type"] == "List" {
        // The search field keeps its text when a new screen opens. Left alone the app would
        // hide the rows of that screen that do not contain it.
        if searchable || nav.iter().any(|screen| screen["q"].is_string()) {
            root["props"]["__hasServerSearch"] = json!(true);
            root["props"]["filtering"] = json!(false);
        }
        if searchable {
            root["props"]["searchText"] = nav.last().map(|screen| screen["q"].clone()).unwrap_or_default();
        }
    }
    if nav.len() > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    view.finish(state, title, root)
}

/// The answer when a screen could not be loaded.
pub fn failed(state: &mut Value, title: &str, reason: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [view.action("Refresh", "refresh", Value::Null)];
    notice(state, view, title, &format!("Could not load: {reason}"), &actions)
}

/// A screen with one message and no rows.
pub fn notice(state: &mut Value, view: ui::View, title: &str, text: &str, actions: &[String]) -> Value {
    let root = ui::node("List", json!({"actionIds": actions}), vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root)
}

// ---- Rows ----

pub fn row(key: &str, title: &str, subtitle: &str, accessories: &[String], actions: &[String]) -> Value {
    let shown: Vec<Value> =
        accessories.iter().filter(|text| !text.is_empty()).map(|text| json!({"text": text})).collect();
    ui::node(
        "List.Item",
        json!({"id": key, "title": title, "subtitle": subtitle, "accessories": shown, "actionIds": actions}),
        vec![],
    )
}

pub fn with_icon(mut row: Value, icon: &str) -> Value {
    if !icon.is_empty() {
        row["props"]["icon"] = json!(icon);
    }
    row
}

pub const PANEL: &str = "List.Item.Detail";

/// Label rows for a metadata panel; empty values are left out. `kind` is "Detail" or `PANEL`.
pub fn labels(kind: &str, pairs: &[(&str, String)]) -> Vec<Value> {
    pairs
        .iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(title, text)| ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![]))
        .collect()
}

pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    let text = if text.is_empty() { &target } else { text };
    Some(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": text, "target": target}), vec![]))
}

/// Words side by side; nothing when there are none.
pub fn tags(kind: &str, title: &str, words: &[String]) -> Option<Value> {
    let children: Vec<Value> = words
        .iter()
        .filter(|text| !text.is_empty())
        .map(|text| ui::node(&format!("{kind}.Metadata.TagList.Item"), json!({"text": text, "color": "blue"}), vec![]))
        .collect();
    (!children.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), children))
}

/// Puts a panel next to a row of a list with `isShowingDetail`.
pub fn with_detail(mut row: Value, markdown: &str, rows: Vec<Value>) -> Value {
    let props = if markdown.is_empty() { json!({}) } else { json!({"markdown": markdown}) };
    let mut detail = ui::node(PANEL, props, vec![]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_from_outside() {
        assert_eq!((grouped(0), grouped(999), grouped(-1234567)), ("0".into(), "999".into(), "-1,234,567".into()));
        assert_eq!(count(1, "plant"), "1 plant");
        assert_eq!(picture(&json!("https://a.example/x.png")), "https://a.example/x.png");
        for bad in [json!("file:///c:/x.png"), json!("http://a.example/x.png"), json!(null), json!(7)] {
            assert_eq!(picture(&bad), "", "{bad}");
        }
        assert_eq!((shorten("\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}", 3), shorten("\u{1f3b2}", 1)), ("\u{43f}\u{440}\u{438}\u{2026}".into(), "\u{1f3b2}".into()));
        assert_eq!((int(&json!("14")), int(&json!(2.9)), int(&json!("x"))), (Some(14), Some(2), None));
    }

    #[test]
    fn times_with_and_without_seconds() {
        assert_eq!(utc("2026-12-25T01:15Z").unwrap().to_rfc3339(), "2026-12-25T01:15:00+00:00");
        assert_eq!(utc("2026-12-25T01:15:30+02:00").unwrap().to_rfc3339(), "2026-12-24T23:15:30+00:00");
        assert!(utc("soon").is_none() && local(&json!(5), "%H").is_empty());
    }

    #[test]
    fn searches_need_every_word() {
        assert!(matches("Oak Planks", "PLANK oak") && matches("\u{416}\u{430}\u{431}\u{430}", "\u{436}\u{430}\u{431}") && matches("x", " "));
        assert!(!matches("Oak Planks", "oak door"));
    }

    #[tokio::test]
    async fn only_successes_are_reused() {
        let (key, minute) = ("test:only-successes", age(false));
        assert!(cached(key, minute, async { Err("down".into()) }).await.is_err());
        assert_eq!(*cached(key, minute, async { Ok(json!(1)) }).await.unwrap(), json!(1));
        assert_eq!(*cached(key, minute, async { Ok(json!(2)) }).await.unwrap(), json!(1));
        assert_eq!(*cached(key, FRESH, async { Ok(json!(3)) }).await.unwrap(), json!(3));
    }
}