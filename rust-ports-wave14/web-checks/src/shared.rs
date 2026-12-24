//! What the extensions of this lane share: screens, loading, notices and small text tools.
use chrono::{NaiveDate, Utc};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

use crate::html;

pub const RUN: &str = "extension:run-command";
pub const SEARCH: &str = "extension:search-text-changed";
pub const REFRESH: &str = "extension:refresh-session";
/// Typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: Duration = Duration::from_millis(280);
/// Rows per page of a long list.
pub const PAGE: usize = 60;

// ---- Text ----

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// One clean line of plain text, with markup and character references resolved.
pub fn plain(value: &Value) -> String {
    ui::clean_line(&html::text(value.as_str().unwrap_or_default()), 600)
}

/// At most `max` characters. The app gives a subtitle all the room it asks for.
pub fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// A count, also when the service sends it as text.
pub fn count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
}

pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn date(raw: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(raw.get(..10)?, "%Y-%m-%d").ok()
}

pub fn today() -> NaiveDate {
    Utc::now().date_naive()
}

/// "in 2 years", "3 months ago", "today".
pub fn distance(day: NaiveDate, today: NaiveDate) -> String {
    let days = (day - today).num_days();
    let (amount, unit) = match days.unsigned_abs() {
        0 => return "today".into(),
        n if n < 31 => (n, "day"),
        n if n < 365 => ((n as f64 / 30.44).round().clamp(1.0, 11.0) as u64, "month"),
        n => ((n as f64 / 365.25).round().max(1.0) as u64, "year"),
    };
    let plural = if amount == 1 { "" } else { "s" };
    if days > 0 {
        format!("in {amount} {unit}{plural}")
    } else {
        format!("{amount} {unit}{plural} ago")
    }
}

/// Every word of `query` has to appear in one of `texts`.
pub fn matches<'a>(query: &str, texts: impl IntoIterator<Item = &'a str>) -> bool {
    let all = texts.into_iter().collect::<Vec<_>>().join("\n").to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

pub fn address(base: &str, query: &[(&str, &str)]) -> String {
    let mut out = base.to_owned();
    for (index, (key, value)) in query.iter().enumerate() {
        out.push(if index == 0 { '?' } else { '&' });
        out.push_str(&format!("{key}={}", sdk::encode_form_query(value)));
    }
    out
}

/// A web address that can stand inside `[...](...)` without closing it.
pub fn markdown_target(raw: &str) -> Option<String> {
    Some(web::safe_link(raw)?.replace('(', "%28").replace(')', "%29"))
}

// ---- Loading ----

/// How long a loaded page is reused, so that going back does not load it again.
pub const RECENT: Duration = Duration::from_secs(300);

static CACHE: Mutex<BTreeMap<String, (Instant, Arc<Value>)>> = Mutex::new(BTreeMap::new());

pub fn recall(key: &str) -> Option<Arc<Value>> {
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.get(key).filter(|(at, _)| at.elapsed() < RECENT).map(|(_, data)| data.clone())
}

pub fn remember(key: &str, data: Value) -> Arc<Value> {
    let data = Arc::new(data);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(key.to_owned(), (Instant::now(), data.clone()));
    while cache.len() > 40 {
        let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone()) else { break };
        cache.remove(&oldest);
    }
    data
}

/// Runs `load` unless a recent success is known. Failures are never kept.
pub async fn cached(
    key: &str,
    fresh: bool,
    load: impl Future<Output = Result<Value, String>>,
) -> Result<Arc<Value>, String> {
    if let Some(known) = recall(key).filter(|_| !fresh) {
        return Ok(known);
    }
    Ok(remember(key, load.await?))
}

/// These services take no credentials, so a refusal means that they do not want this client.
pub fn accepted(service: &str, reply: web::Reply) -> Result<web::Reply, String> {
    match reply.status {
        401 | 403 => Err(format!("{service} refused the request (HTTP {}). Open the website instead.", reply.status)),
        _ => reply.success(),
    }
}

pub async fn get_json(service: &str, url: &str, fresh: bool) -> Result<Arc<Value>, String> {
    cached(url, fresh, async { accepted(service, web::Request::get(url).send().await?)?.json() }).await
}

/// Loads a web page and says where its redirects ended.
pub async fn page(start: &str, allow_http: bool) -> Result<(web::Reply, String), String> {
    let mut at = Url::parse(start).map_err(|_| "Invalid address")?;
    let load = async {
        for _ in 0..8 {
            let mut request = web::Request::get(at.as_str())
                .header("Accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.5")
                .limit(8 * 1024 * 1024);
            request.allow_http = allow_http;
            let reply = request.send().await?;
            let next = match reply.status {
                301 | 302 | 303 | 307 | 308 => reply.header("location").and_then(|to| at.join(to).ok()),
                _ => None,
            };
            match next {
                Some(next) => at = next,
                None => return Ok((reply, at.to_string())),
            }
        }
        Err("The page redirects too many times".to_owned())
    };
    tokio::time::timeout(Duration::from_secs(20), load)
        .await
        .unwrap_or_else(|_| Err("The page took too long to answer".into()))
}

// ---- Host calls ----

/// True only when the user pressed `button`.
pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let ask = json!({
        "title": title, "message": title, "detail": message, "type": "warning",
        "buttons": ["Cancel", button], "defaultId": 0, "cancelId": 0,
    });
    Ok(ctx.host("host.dialog.confirm", ask).await?["response"] == 1)
}

pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    let reply = ctx.host("host.clipboard.read", json!({"format": "text"})).await;
    let reply = reply.map_err(|_| "Tezbar could not read the clipboard")?;
    Ok(reply.as_str().or_else(|| reply["text"].as_str()).unwrap_or_default().to_owned())
}

// ---- Navigation ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it.

pub enum Step {
    Show { fresh: bool },
    Verb(String, Value),
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

pub fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut());
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change {
            screen[key.as_str()] = value.clone();
        }
    }
}

pub fn push(state: &mut Value, screen: Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 32) {
        nav.push(screen);
    }
}

pub fn pop(state: &mut Value) {
    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
        nav.pop();
    }
}

/// Handles what is the same in all extensions. `root` is the first screen. Screens with a `q`
/// key take the search text; `pages` and `page` start over when it changes.
pub async fn step(
    ctx: &ExtensionContext,
    op: &str,
    payload: &Value,
    state: &mut Value,
    mut root: Value,
) -> Result<Step, String> {
    let show = |fresh| Ok(Step::Show { fresh });
    if op == RUN || !state["nav"].is_array() {
        if root["q"].is_string() {
            root["q"] = json!(ui::clean_line(ui::text(payload, "searchText"), 400));
        }
        state["nav"] = json!([root]);
        return show(false);
    }
    match op {
        SEARCH => {
            let text = json!(ui::clean_line(ui::text(payload, "searchText"), 4000));
            let nav = state["nav"].as_array_mut().map(Vec::as_mut_slice).unwrap_or_default();
            let depth = nav.len();
            // On a screen above the search the text waits until the user is back.
            let Some(at) = nav.iter().rposition(|screen| screen["q"].is_string()) else {
                return Ok(Step::Done(sdk::unchanged()));
            };
            let screen = &mut nav[at];
            if screen["q"] != text {
                screen["q"] = text;
                screen["pages"] = json!(1);
                screen["page"] = json!(1);
                screen["label"] = Value::Null;
            }
            if at + 1 == depth { show(false) } else { Ok(Step::Done(sdk::unchanged())) }
        }
        "extension:load-more" => {
            let pages = pages(&top(state)) + 1;
            change_top(state, &json!({"pages": pages}));
            show(false)
        }
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(false) };
            let text = data.as_str().unwrap_or_default();
            match verb.as_str() {
                "open" => ui::open_url(ctx, text).await.map(Step::Done),
                "copy" => ui::copy_text(ctx, text, "Copied").await.map(Step::Done),
                "settings" => {
                    ctx.host("host.settings.open", json!({"section": "extensions"}))
                        .await
                        .map_err(|_| "Tezbar could not open the settings")?;
                    Ok(Step::Done(sdk::unchanged()))
                }
                "refresh" => show(true),
                "back" => {
                    pop(state);
                    show(false)
                }
                "push" => {
                    push(state, data);
                    show(false)
                }
                "set" => {
                    change_top(state, &data);
                    show(false)
                }
                _ => Ok(Step::Verb(verb, data)),
            }
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

pub fn pages(screen: &Value) -> usize {
    screen["pages"].as_u64().unwrap_or(1).clamp(1, 1000) as usize
}

pub fn query(screen: &Value) -> &str {
    ui::text(screen, "q").trim()
}

/// Completes a screen: Back, and a search field that this extension answers itself. The field
/// keeps its text when a new screen opens; left alone, the app would hide the rows of the new
/// screen that do not contain it.
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value) -> Value {
    if list(&state["nav"]).len() > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
    }
    if root["type"] == "List" {
        root["props"]["__hasServerSearch"] = json!(true);
        root["props"]["filtering"] = json!(false);
        if let Some(q) = top(state)["q"].as_str() {
            root["props"]["searchText"] = json!(q);
        }
    }
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = Value::Null;
    reply
}

/// What a screen without rows says.
pub struct Message<'a> {
    pub heading: &'a str,
    pub text: &'a str,
}

/// A screen with one message and its actions.
pub fn notice(state: &mut Value, view: ui::View, title: &str, message: Message, actions: &[String]) -> Value {
    let empty = ui::empty("List.EmptyView", message.heading, message.text, actions);
    let root = ui::node("List", json!({"actionIds": actions}), vec![empty]);
    finish(state, view, title, root)
}

/// The answer when a screen could not be loaded. `site` is (action title, address).
pub fn failed(state: &mut Value, title: &str, heading: &str, reason: &str, site: Option<(&str, &str)>) -> Value {
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if let Some((label, url)) = site {
        actions.push(view.action(label, "open", url));
    }
    notice(state, view, title, Message { heading, text: reason }, &actions)
}

pub fn with_notice(mut reply: Value, message: &str, success: bool) -> CoreResult {
    reply["effects"] = ui::toast(message, "", success)["effects"].take();
    Ok(reply)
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

/// The panel beside a row of a list with `isShowingDetail`.
pub fn with_detail(mut row: Value, markdown: Option<String>, facts: Vec<Value>) -> Value {
    let mut detail = ui::node("List.Item.Detail", json!({}), vec![]);
    if let Some(markdown) = markdown {
        detail["props"]["markdown"] = json!(markdown);
    }
    if !facts.is_empty() {
        detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), facts);
    }
    row["children"] = json!([detail]);
    row
}

/// A labelled fact. `kind` is "Detail" or "List.Item.Detail".
pub fn fact(kind: &str, title: &str, text: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Label"), json!({"title": title, "text": text}), vec![])
}

/// A labelled link, or a plain fact when the address is not one for a browser.
pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Value {
    match web::safe_link(target) {
        Some(target) => {
            let props = json!({"title": title, "text": text, "target": target});
            ui::node(&format!("{kind}.Metadata.Link"), props, vec![])
        }
        None => fact(kind, title, text),
    }
}

pub fn line(kind: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![])
}

pub fn dropdown(action: &str, tooltip: &str, selected: &str, options: &[(String, String)]) -> Value {
    let items = options
        .iter()
        .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
        .collect();
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": action}), items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(raw: &str) -> NaiveDate {
        date(raw).unwrap()
    }

    #[test]
    fn distances_read_naturally() {
        let now = day("2026-12-24");
        for (other, expected) in [
            ("2026-12-24", "today"),
            ("2026-12-25", "in 1 day"),
            ("2026-12-20", "4 days ago"),
            ("2027-01-31", "in 1 month"),
            ("2026-06-24", "6 months ago"),
            ("2027-12-20", "in 11 months"),
            ("2028-12-31", "in 2 years"),
            ("2025-12-24", "1 year ago"),
        ] {
            assert_eq!(distance(day(other), now), expected, "{other}");
        }
    }

    #[test]
    fn dates_that_are_none_are_refused() {
        for bad in ["", "2026", "2026-13-01", "жжжжжжжжжж", "ab-😀-cdefghij"] {
            assert_eq!(date(bad), None, "{bad}");
        }
        assert_eq!(date("2026-12-24T10:00:00Z"), Some(day("2026-12-24")));
    }

    #[test]
    fn texts_are_cut_between_characters() {
        assert_eq!(short("Привет 😀 мир", 9), "Привет 😀…");
        assert_eq!(short("short", 5), "short");
        assert_eq!(short("", 0), "");
        assert_eq!(plain(&json!("<b>Да</b> &amp; 😀\n x")), "Да & 😀 x");
        assert!(plain(&json!("ж".repeat(5000))).len() <= 600);
    }

    #[test]
    fn numbers_and_addresses() {
        assert_eq!([0, 999, 1000, 1000324].map(thousands), ["0", "999", "1,000", "1,000,324"]);
        assert_eq!((count(&json!("12")), count(&json!(12)), count(&json!("x"))), (Some(12), Some(12), None));
        assert_eq!(address("https://a.b/c", &[("q", "a&b ж"), ("n", "1")]), "https://a.b/c?q=a%26b+%D0%B6&n=1");
        assert_eq!(markdown_target("https://a.b/x_(y)").as_deref(), Some("https://a.b/x_%28y%29"));
        assert_eq!(markdown_target("javascript:alert(1)"), None);
    }

    #[test]
    fn every_word_has_to_match() {
        assert!(matches("NODE js", ["Node.js", "framework"]));
        assert!(matches("", ["x"]));
        assert!(!matches("node ruby", ["Node.js", "framework"]));
    }

    #[test]
    fn only_successes_are_reused() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(async {
            assert!(cached("test", false, async { Err("down".into()) }).await.is_err());
            assert_eq!(*cached("test", false, async { Ok(json!(1)) }).await.unwrap(), json!(1));
            assert_eq!(*cached("test", false, async { Ok(json!(2)) }).await.unwrap(), json!(1));
            assert_eq!(*cached("test", true, async { Ok(json!(3)) }).await.unwrap(), json!(3));
        });
    }
}
