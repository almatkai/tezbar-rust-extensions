//! What the sports extensions share: feeds, local times, navigation and rows.
use chrono::{DateTime, Datelike, Duration as Span, Local, NaiveDate, TimeZone, Utc};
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

/// One clean line of text from a string or a number; empty for anything else. Feeds put
/// invisible direction marks into match clocks, which are dropped.
pub fn show(value: &Value) -> String {
    let raw = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return String::new(),
    };
    let visible: String = raw
        .chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{feff}'))
        .collect();
    ui::clean_line(&visible, 300)
}

/// An identifier that is safe inside a URL path; empty for anything else.
pub fn id(value: &Value) -> String {
    let text = show(value);
    let safe = !text.is_empty() && text.len() <= 24 && text.bytes().all(|b| b.is_ascii_alphanumeric());
    if safe { text } else { String::new() }
}

/// The first of these that says something.
pub fn first(options: &[String]) -> String {
    options.iter().find(|text| !text.is_empty()).cloned().unwrap_or_default()
}

/// Where a match is in its life.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Phase {
    Upcoming,
    Live,
    Finished,
    /// Postponed, abandoned or cancelled.
    Off,
}

// ---- Feeds ----

/// How long a loaded page is reused, so that going back does not load it again.
pub const RECENT: Duration = Duration::from_secs(45);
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
        if let Some((at, data)) = cache.get(key).filter(|(at, _)| at.elapsed() < max_age) {
            let _ = at;
            return Ok(data.clone());
        }
    }
    let data = Arc::new(load.await?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key.to_owned(), (Instant::now(), data.clone()));
        while cache.len() > 24 {
            let oldest = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone());
            match oldest {
                Some(key) => cache.remove(&key),
                None => break,
            };
        }
    }
    Ok(data)
}

/// These services take no credentials, so a refusal means that they do not want this client.
pub async fn send(service: &str, request: web::Request) -> Result<web::Reply, String> {
    let reply = request.send().await?;
    match reply.status {
        401 | 403 => Err(format!(
            "{service} refused the request (HTTP {}). It may not allow apps to read this page.",
            reply.status
        )),
        _ => reply.success(),
    }
}

pub async fn get(service: &str, url: &str, max_age: Duration) -> Result<Arc<Value>, String> {
    cached(url, max_age, async { send(service, web::Request::get(url)).await?.json() }).await
}

// ---- Times ----

pub fn utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw).ok().map(|t| t.with_timezone(&Utc))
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
        // Around New Year the weekday still helps; further away it does not.
        n if n.abs() < 60 => date.format("%a %-d %b %Y").to_string(),
        _ => date.format("%-d %b %Y").to_string(),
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

/// "in 2d 3h", "in 45m", or nothing once the time has passed.
pub fn countdown(until: Span) -> String {
    let minutes = until.num_minutes();
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        _ if minutes < 1 => String::new(),
        (0, 0, m) => format!("in {m}m"),
        (0, h, m) => format!("in {h}h {m}m"),
        (d, h, _) => format!("in {d}d {h}h"),
    }
}

// ---- Navigation ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it.

pub enum Step {
    Show { fresh: bool, auto: bool },
    Verb(String, Value),
    Done(Value),
}

pub fn top(state: &Value) -> Value {
    list(&state["nav"]).last().cloned().unwrap_or(Value::Null)
}

fn change_top(state: &mut Value, change: &Value) {
    let screen = state["nav"].as_array_mut().and_then(|nav| nav.last_mut());
    if let (Some(screen), Some(change)) = (screen, change.as_object()) {
        for (key, value) in change.iter().filter(|(key, _)| *key != "$") {
            screen[key.as_str()] = value.clone();
        }
    }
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
    let show = |fresh| Ok(Step::Show { fresh, auto: false });
    if op == "extension:run-command" || !state["nav"].is_array() {
        if root["q"].is_string() {
            root["q"] = json!(ui::bounded(ui::text(payload, "searchText"), 200));
        }
        *state = json!({"nav": [root]});
        return show(false);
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
                    if at + 1 == depth { show(false) } else { Ok(Step::Done(sdk::unchanged())) }
                }
                None => Ok(Step::Done(sdk::unchanged())),
            }
        }
        "extension:load-more" => {
            let pages = int(&top(state)["pages"]).unwrap_or(1) + 1;
            change_top(state, &json!({"pages": pages}));
            show(false)
        }
        "extension:refresh-session" if state["live"] == true => Ok(Step::Show { fresh: true, auto: true }),
        "extension:invoke-action" => {
            let Some((verb, data)) = ui::route(state, payload) else { return show(false) };
            match verb.as_str() {
                "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await.map(Step::Done),
                "copy" => ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Copied").await.map(Step::Done),
                "refresh" => show(true),
                "back" => {
                    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() > 1) {
                        nav.pop();
                    }
                    show(false)
                }
                "push" => {
                    if let Some(nav) = state["nav"].as_array_mut().filter(|nav| nav.len() < 32) {
                        nav.push(data);
                    }
                    show(false)
                }
                "set" => {
                    change_top(state, &data);
                    if let (Some(key), Some(value)) = (data["$"].as_str(), payload["formValues"]["value"].as_str()) {
                        change_top(state, &json!({key: ui::bounded(value, 100)}));
                    }
                    show(false)
                }
                _ => Ok(Step::Verb(verb, data)),
            }
        }
        _ => Ok(Step::Done(sdk::unchanged())),
    }
}

/// A dropdown that stores the choice under `key` of the current screen, together with `reset`.
pub fn choice(
    view: &mut ui::View,
    tooltip: &str,
    selected: &str,
    key: &str,
    mut reset: Value,
    options: &[(String, String)],
) -> Value {
    reset["$"] = json!(key);
    let action = view.callback("set", reset);
    ui::node(
        "List.Dropdown",
        json!({"tooltip": tooltip, "value": selected, "actionId": action}),
        options
            .iter()
            .map(|(value, title)| ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![]))
            .collect(),
    )
}

/// Completes a screen: Back, polling only while something is live, and search behaviour.
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value, poll: Option<u64>) -> Value {
    let nav = list(&state["nav"]);
    if nav.len() > 1 {
        root["props"]["backActionId"] = json!(view.callback("back", Value::Null));
        let searchable = nav.last().is_some_and(|screen| screen["q"].is_string());
        if !searchable && root["type"] != "Detail" && root["type"] != "Form" {
            // The search field keeps its text when a new screen opens. Left alone the app
            // would hide the rows of this screen that do not contain it.
            root["props"]["filtering"] = json!(false);
            if nav.iter().any(|screen| screen["q"].is_string()) {
                root["props"]["__hasServerSearch"] = json!(true);
            }
        }
    }
    state["live"] = json!(poll.is_some());
    state["stale"] = json!(false);
    let mut reply = view.finish(state, title, root);
    reply["refreshMs"] = json!(poll);
    reply
}

/// The answer when a screen could not be loaded. An automatic refresh keeps the last scores
/// on screen and says once that they are getting old.
pub fn failed(state: &mut Value, auto: bool, title: &str, reason: &str, page: &str) -> Value {
    if auto {
        if state["stale"] == true {
            return sdk::unchanged();
        }
        state["stale"] = json!(true);
        return ui::toast("Scores are not updating", reason, false);
    }
    let mut view = ui::View::default();
    let mut actions = vec![view.action("Refresh", "refresh", Value::Null)];
    if !page.is_empty() {
        actions.push(view.action("Open in Browser", "open", page));
    }
    // An old season that cannot be loaded must not be a dead end.
    if top(state)["season"].as_str().is_some_and(|season| !season.is_empty()) {
        actions.push(view.action("Show Current Season", "set", json!({"season": ""})));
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
    if top(state)["q"].is_string() {
        props["__hasServerSearch"] = json!(true);
        props["filtering"] = json!(false);
        props["searchText"] = top(state)["q"].clone();
    }
    let root = ui::node("List", props, vec![ui::empty("List.EmptyView", title, text, actions)]);
    finish(state, view, title, root, None)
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


/// Puts a metadata panel next to a row of a list with `isShowingDetail`.
pub fn with_detail(mut row: Value, rows: Vec<Value>) -> Value {
    let mut detail = ui::node("List.Item.Detail", json!({}), vec![]);
    detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), rows);
    row["children"] = json!([detail]);
    row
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
        let kickoff = utc("2026-12-26T20:00:00Z").unwrap();
        let almaty = kickoff.with_timezone(&FixedOffset::east_opt(5 * 3600).unwrap());
        assert_eq!(moment(&almaty, date("2026-12-26")), "Tomorrow 01:00");
        assert_eq!(moment(&almaty, date("2026-12-27")), "Today 01:00");
        let new_york = kickoff.with_timezone(&FixedOffset::west_opt(5 * 3600).unwrap());
        assert_eq!(moment(&new_york, date("2026-12-20")), "Sat 26 Dec 15:00");
        assert_eq!(moment(&new_york, date("2027-01-02")), "Sat 26 Dec 2026 15:00");
        assert_eq!(moment(&new_york, date("2028-01-02")), "26 Dec 2026 15:00");
    }

    #[test]
    fn countdowns_stop_at_kickoff() {
        for (minutes, expected) in [(-5, ""), (0, ""), (5, "in 5m"), (125, "in 2h 5m"), (1500, "in 1d 1h")] {
            assert_eq!(countdown(Span::minutes(minutes)), expected);
        }
    }

    #[test]
    fn ids_cannot_change_the_address() {
        assert_eq!(id(&json!(9825)), "9825");
        assert_eq!(id(&json!("9825")), "9825");
        for bad in [json!("../x"), json!("1?a=b"), json!(""), json!(null), json!("1".repeat(40)), json!("9 8")] {
            assert_eq!(id(&bad), "", "{bad}");
        }
    }

    #[test]
    fn invisible_marks_and_long_text_are_cut() {
        assert_eq!(show(&json!("67\u{200e}\u{2019}\u{200e}")), "67\u{2019}");
        assert!(show(&json!("Кайрат ⚽ ".repeat(500))).len() <= 300);
        assert_eq!(show(&json!({"a": 1})), "");
    }

    #[tokio::test]
    async fn only_successes_are_reused() {
        let key = "test:only-successes";
        assert!(cached(key, RECENT, async { Err("down".into()) }).await.is_err());
        assert_eq!(*cached(key, RECENT, async { Ok(json!(1)) }).await.unwrap(), json!(1));
        assert_eq!(*cached(key, RECENT, async { Ok(json!(2)) }).await.unwrap(), json!(1));
        assert_eq!(*cached(key, FRESH, async { Ok(json!(3)) }).await.unwrap(), json!(3));
    }

    #[test]
    fn a_failed_refresh_keeps_the_scores_and_says_so_once() {
        let mut state = json!({"nav": [{"v": "x"}], "live": true});
        let reply = failed(&mut state, true, "t", "down", "");
        assert_eq!(reply["mode"], "unchanged");
        assert_eq!(reply["effects"][0]["message"], "down");
        assert!(failed(&mut state, true, "t", "down", "")["effects"].is_null());
    }
}
