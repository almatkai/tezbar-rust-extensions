//! What the extensions of this lane share: values, feeds, times, navigation, rows and markup.
//! Values, feeds, times and navigation follow `live-status/src/shared.rs` of wave 13.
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

/// "3 weeks ago".
pub fn ago(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (now - time).num_seconds();
    for (unit, length) in
        [("year", 31_536_000), ("month", 2_592_000), ("week", 604_800), ("day", 86_400), ("hour", 3600), ("minute", 60)]
    {
        if seconds >= length {
            return format!("{} ago", count((seconds / length) as usize, unit));
        }
    }
    "just now".into()
}

// ---- Navigation ----
//
// `state.nav` is a stack of screens, each a small object that says what to show. Screens are
// drawn from it every time, so nothing on screen can disagree with it.

pub enum Step {
    Show(bool),
    Verb(Value),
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
        "settings" => {
            ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
            Ok(Step::Done(sdk::unchanged()))
        }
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
            Ok(Step::Show(false))
        }
        _ => Ok(Step::Verb(data)),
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
pub fn finish(state: &mut Value, mut view: ui::View, title: &str, mut root: Value) -> Value {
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

/// The answer when a screen could not be loaded.
pub fn failed(state: &mut Value, title: &str, reason: &str, page: &str) -> Value {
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

pub fn separator(kind: &str) -> Value {
    ui::node(&format!("{kind}.Metadata.Separator"), json!({}), vec![])
}

pub fn link(kind: &str, title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    Some(ui::node(&format!("{kind}.Metadata.Link"), json!({"title": title, "text": text, "target": target}), vec![]))
}

/// Coloured words; nothing when there are none.
pub fn tags(kind: &str, title: &str, words: &[(String, &str)]) -> Option<Value> {
    let children: Vec<Value> = words
        .iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, color)| {
            ui::node(&format!("{kind}.Metadata.TagList.Item"), json!({"text": text, "color": color}), vec![])
        })
        .collect();
    (!children.is_empty()).then(|| ui::node(&format!("{kind}.Metadata.TagList"), json!({"title": title}), children))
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

// ---- Markup ----

#[derive(Debug, PartialEq)]
pub enum Piece {
    Text(String),
    Tag { name: String, closing: bool, attributes: Vec<(String, String)> },
}

impl Piece {
    pub fn attribute(&self, key: &str) -> &str {
        match self {
            Piece::Tag { attributes, .. } => {
                attributes.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str()).unwrap_or_default()
            }
            Piece::Text(_) => "",
        }
    }
}

/// Splits HTML or simple XML into tags and decoded text. Comments, doctypes and processing
/// instructions are dropped. A `<` that starts no tag stays text.
pub fn pieces(input: &str) -> Vec<Piece> {
    let mut out = vec![];
    let mut text = String::new();
    let mut rest = input;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(comment) = after.strip_prefix("!--") {
            rest = comment.split_once("-->").map_or("", |(_, tail)| tail);
            continue;
        }
        match tag(after) {
            Some((piece, tail)) => {
                if !text.is_empty() {
                    out.push(Piece::Text(entities(&std::mem::take(&mut text))));
                }
                out.extend(piece);
                rest = tail;
            }
            None => {
                text.push('<');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        out.push(Piece::Text(entities(&text)));
    }
    out
}

/// Reads one tag after its `<`. The piece is `None` for a declaration.
fn tag(after: &str) -> Option<(Option<Piece>, &str)> {
    if after.starts_with(['!', '?']) {
        return after.split_once('>').map(|(_, tail)| (None, tail));
    }
    let (closing, body) = after.strip_prefix('/').map_or((false, after), |body| (true, body));
    if !body.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let end = body.find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))?;
    let (name, mut rest) = body.split_at(end);
    // "<https://example.com>" is a Markdown link.
    if rest.starts_with([':', '@', '.']) {
        return None;
    }
    let mut attributes = vec![];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if let Some(tail) = rest.strip_prefix('>') {
            return Some((Some(Piece::Tag { name: name.to_ascii_lowercase(), closing, attributes }), tail));
        }
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))?;
        let (key, tail) = rest.split_at(end);
        rest = tail.trim_start();
        let mut value = "";
        if let Some(tail) = rest.strip_prefix('=') {
            let tail = tail.trim_start();
            let quote = tail.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, rest) = match quote {
                Some(quote) => tail[1..].split_once(quote)?,
                None => tail.split_at(tail.find(|c: char| c.is_whitespace() || c == '>')?),
            };
        } else if key.is_empty() {
            return None;
        }
        attributes.push((key.to_ascii_lowercase(), entities(value)));
    }
}

pub fn entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(end, _)| end);
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];
            let number = match name.strip_prefix('#') {
                Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16).ok(),
                Some(digits) => digits.parse().ok(),
                None => None,
            };
            let named = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "ndash" => '\u{2013}',
                "mdash" => '\u{2014}',
                "lsquo" => '\u{2018}',
                "rsquo" => '\u{2019}',
                "ldquo" => '\u{201c}',
                "rdquo" => '\u{201d}',
                "hellip" => '\u{2026}',
                "eacute" => '\u{e9}',
                _ => number.and_then(char::from_u32)?,
            };
            Some((named, end + 1))
        });
        match decoded {
            Some((c, length)) => {
                out.push(c);
                rest = &rest[length..];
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

/// Turns the HTML inside Markdown into Markdown. Text stays as it is, code blocks included.
pub fn html_to_markdown(input: &str) -> String {
    let mut out = String::new();
    for (index, part) in input.split("```").enumerate() {
        if index % 2 == 1 {
            out.push_str(&format!("```{part}```"));
        } else {
            convert(part, &mut out, |text| text.to_owned());
        }
    }
    tidy(&out)
}

/// The same for plain HTML, whose text is escaped.
pub fn html_text(input: &str) -> String {
    let mut out = String::new();
    convert(input, &mut out, ui::escape_markdown);
    tidy(&out)
}

fn convert(input: &str, out: &mut String, text: impl Fn(&str) -> String) {
    let mut links: Vec<Option<String>> = vec![];
    let mut hidden = 0usize;
    for piece in pieces(input) {
        let Piece::Tag { name, closing, .. } = &piece else {
            if let (Piece::Text(raw), 0) = (&piece, hidden) {
                out.push_str(&text(raw));
            }
            continue;
        };
        match (name.as_str(), closing) {
            ("script" | "style" | "iframe", false) => hidden += 1,
            ("script" | "style" | "iframe", true) => hidden = hidden.saturating_sub(1),
            ("br", _) => out.push_str("  \n"),
            ("hr", _) => out.push_str("\n\n---\n\n"),
            ("b" | "strong", _) => out.push_str("**"),
            ("i" | "em", _) => out.push('*'),
            ("code", _) => out.push('`'),
            ("li", false) => out.push_str("\n- "),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => {
                let level = name[1..].parse().unwrap_or(2);
                out.push_str(&format!("\n\n{} ", "#".repeat(level)));
            }
            ("p" | "div" | "center" | "ul" | "ol" | "table" | "tr" | "details" | "summary", _)
            | ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => out.push_str("\n\n"),
            ("img", _) => {
                let source = picture(&json!(piece.attribute("src")));
                if !source.is_empty() {
                    out.push_str(&format!("![{}]({source})", ui::escape_markdown(piece.attribute("alt"))));
                }
            }
            ("a", false) => {
                let target = web::safe_link(piece.attribute("href"));
                if target.is_some() {
                    out.push('[');
                }
                links.push(target);
            }
            ("a", true) => {
                if let Some(target) = links.pop().flatten() {
                    out.push_str(&format!("]({target})"));
                }
            }
            _ => {}
        }
    }
    for target in links.into_iter().rev().flatten() {
        out.push_str(&format!("]({target})"));
    }
}

/// At most one empty line in a row.
fn tidy(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blank = 0;
    for line in input.lines() {
        blank = if line.trim().is_empty() { blank + 1 } else { 0 };
        if blank < 2 {
            out.push_str(if blank == 1 { "" } else { line });
            out.push('\n');
        }
    }
    out.trim().to_owned()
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
        assert_eq!(moment(&start, date("2026-12-20")), "Sat 26 Dec 20:00");
        assert_eq!(ago(start, start + chrono::Duration::days(15)), "2 weeks ago");
        assert_eq!(ago(start, start - chrono::Duration::days(1)), "just now");
    }

    #[test]
    fn ids_cannot_change_the_address() {
        assert_eq!(id(&json!(9825)), "9825");
        assert_eq!(id(&json!("l1_match-9")), "l1_match-9");
        for bad in [json!("../x"), json!("1?a=b"), json!(""), json!(null), json!("1".repeat(200)), json!("9 8")] {
            assert_eq!(id(&bad), "", "{bad}");
        }
    }

    #[test]
    fn numbers_and_pictures() {
        assert_eq!((grouped(0), grouped(999), grouped(-1234567)), ("0".into(), "999".into(), "-1,234,567".into()));
        assert_eq!(count(1, "user"), "1 user");
        assert_eq!(picture(&json!("http://a.example/x.png")), "https://a.example/x.png");
        assert_eq!(picture(&json!("file:///c:/x.png")), "");
        assert_eq!(capital("élan"), "Élan");
    }

    #[test]
    fn markup_is_split_and_decoded() {
        let found = pieces("<?xml version=\"1.0\"?><!-- <x> --><name value='A &quot;B&quot; > c' /> 1 < 2 &#1078;&#x1F3B2;&bad;</name>");
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0].attribute("value"), "A \"B\" > c");
        assert_eq!(found[1], Piece::Text(" 1 < 2 ж🎲&bad;".into()));
        for broken in ["<", "<a", "<a href=", "<a href='x", "</", "<!--", "<!", "&", "&#;", "&#x;", "<a b=>", "&#xD800;", "<é>"] {
            pieces(broken);
            html_to_markdown(broken);
        }
    }

    #[test]
    fn html_becomes_markdown() {
        let html = "<center><b>Fast</b><br>x</center><a href=\"https://a.example/\"><img src='http://b.example/i.png' alt='[z]'></a><a href=\"javascript:1\">no</a>";
        let out = html_to_markdown(html);
        assert_eq!(out, "**Fast**  \nx\n\n[![\\[z\\]](https://b.example/i.png)](https://a.example/)no");
        assert_eq!(html_to_markdown("a <https://x.example> b\n```\nVec<T>\n```"), "a <https://x.example> b\n```\nVec<T>\n```");
        assert_eq!(html_text("a_b<i>c</i><script>alert()</script>"), "a\\_b*c*");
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
