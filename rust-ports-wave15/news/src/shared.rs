//! What the ten extensions of this lane have in common: rows, lists, notices and saved choices.
use chrono::{DateTime, Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Reply}};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const REFRESH: &str = "extension:refresh-session";
/// Rows shown before the app asks for more.
pub const PAGE: usize = 100;
const CHOICES: &str = "choices";

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn pref(payload: &Value, name: &str) -> String {
    ui::text(&payload["preferences"], name).trim().to_owned()
}

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

/// An answer from a public address, where nobody has credentials to check.
pub fn public(reply: Reply) -> Result<Reply, String> {
    match reply.status {
        401 | 403 => Err(format!("The site refused the request (HTTP {}). Try again later.", reply.status)),
        404 | 410 => Err(format!("The site no longer has this page (HTTP {})", reply.status)),
        _ => reply.success(),
    }
}

/// JSON from a public address.
pub async fn json(url: &str) -> Result<Value, String> {
    let request = web::Request::get(url).header("Accept", "application/json").limit(10 * 1024 * 1024).timeout(30);
    public(request.follow().send().await?)?.json()
}

/// Keeps a loaded value. When loading fails the error is only shown full size if there is nothing
/// to keep on the screen; otherwise it is a notice.
pub fn keep(state: &mut Value, loaded: Result<Value, String>) -> Result<(), String> {
    match loaded {
        Ok(data) => {
            state["data"] = data;
            state["error"] = Value::Null;
            Ok(())
        }
        Err(reason) if state["data"].is_null() => {
            state["error"] = json!(reason);
            Ok(())
        }
        Err(reason) => Err(reason),
    }
}

/// Small choices such as the selected section survive the session. They are not worth an error.
pub async fn recall(ctx: &ExtensionContext, key: &str) -> Value {
    sdk::read_store(ctx, CHOICES).await.map(|saved| saved[key].clone()).unwrap_or_default()
}

pub async fn remember(ctx: &ExtensionContext, key: &'static str, value: impl Into<Value>) {
    let value = value.into();
    let _ = sdk::update_store(ctx, CHOICES, move |saved| {
        if !saved.is_object() {
            *saved = json!({});
        }
        saved[key] = value;
        Ok(())
    })
    .await;
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

/// Open and copy, which every extension has.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> Option<CoreResult> {
    let text = data.as_str().unwrap_or_default();
    Some(match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        _ => return None,
    })
}

/// The choice made in a dropdown.
pub fn chosen(payload: &Value) -> String {
    ui::text(&payload["formValues"], "value").to_owned()
}

pub fn key(view: &mut View, id: &str, key: &str, modifiers: &[&str]) {
    if let Some(action) = view.actions.iter_mut().find(|action| action["id"] == id) {
        action["shortcut"] = json!({"key": key, "modifiers": modifiers});
    }
}

pub fn refresh(view: &mut View) -> String {
    let id = view.action("Refresh", "refresh", Value::Null);
    key(view, &id, "r", &["cmd"]);
    id
}

pub fn back(view: &mut View) -> String {
    view.callback("back", Value::Null)
}

/// Open and copy actions for a row, or none when the source gave no usable address.
pub fn link_ids(view: &mut View, link: &str) -> Vec<String> {
    if link.is_empty() {
        return vec![];
    }
    let open = view.action("Open in Browser", "open", link);
    let copy = view.action("Copy Link", "copy", link);
    key(view, &copy, "c", &["cmd", "shift"]);
    vec![open, copy]
}

/// The message in place of rows after a failure, with a way to try again.
pub fn failed(view: &mut View, title: &str, reason: &str) -> Value {
    let ids = [refresh(view)];
    ui::empty("List.EmptyView", title, &format!("{reason}\n\nPress Refresh to try again."), &ids)
}

pub struct Row {
    props: Value,
    children: Vec<Value>,
}

impl Row {
    pub fn new(id: impl Into<String>, icon: &str, title: &str) -> Self {
        let title = if title.trim().is_empty() { "Untitled" } else { title };
        Self { props: json!({"id": id.into(), "icon": icon, "title": title, "accessories": []}), children: vec![] }
    }

    pub fn set(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.props[name] = value.into();
        self
    }

    fn accessory(mut self, value: Value) -> Self {
        if let Some(all) = self.props["accessories"].as_array_mut() {
            all.push(value);
        }
        self
    }

    pub fn note(self, text: &str) -> Self {
        if text.is_empty() { self } else { self.accessory(json!({"text": text})) }
    }

    pub fn tag(self, text: &str) -> Self {
        if text.is_empty() { self } else { self.accessory(json!({"tag": text})) }
    }

    /// More words the app's own filter should find the row by.
    pub fn words(self, words: &[&str]) -> Self {
        self.set("keywords", json!(words))
    }

    pub fn pane(mut self, markdown: &str, facts: &[(&str, String)]) -> Self {
        let label = |(title, text): &(&str, String)| {
            ui::node("List.Item.Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
        };
        let rows: Vec<_> = facts.iter().filter(|(_, text)| !text.is_empty()).map(label).collect();
        let below = if rows.is_empty() { vec![] } else { vec![ui::node("List.Item.Detail.Metadata", json!({}), rows)] };
        self.children = vec![ui::node("List.Item.Detail", json!({"markdown": markdown}), below)];
        self
    }

    pub fn actions(mut self, ids: Vec<String>) -> Value {
        self.props["actionIds"] = json!(ids);
        ui::node("List.Item", self.props, self.children)
    }
}

pub fn label(title: &str, text: &str) -> Value {
    ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![])
}

pub fn web_link(title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    Some(ui::node("Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![]))
}

pub fn separator() -> Value {
    ui::node("Detail.Metadata.Separator", json!({}), vec![])
}

/// A page of text with facts beside it.
pub fn detail(markdown: &str, facts: Vec<Value>, back: Option<String>, ids: Vec<String>) -> Value {
    let mut node = ui::node("Detail", json!({"markdown": markdown, "actionIds": ids}), vec![]);
    if let Some(back) = back {
        node["props"]["backActionId"] = json!(back);
    }
    if !facts.is_empty() {
        node["metadata"] = ui::node("Detail.Metadata", json!({}), facts);
    }
    node
}

pub fn menu_item(value: &str, title: &str) -> Value {
    ui::node("List.Dropdown.Item", json!({"value": value, "title": title}), vec![])
}

/// A menu beside the search field, for choices that are grouped.
pub fn menu(view: &mut View, tooltip: &str, selected: &str, verb: &str, children: Vec<Value>) -> Value {
    let id = view.callback(verb, Value::Null);
    ui::node("List.Dropdown", json!({"tooltip": tooltip, "value": selected, "actionId": id}), children)
}

/// The words typed into the search field of a list that this extension filters itself.
pub fn query(state: &Value) -> String {
    ui::text(state, "query").trim().to_lowercase()
}

/// Every word of the search has to appear somewhere in the row.
pub fn matches(query: &str, fields: &[&str]) -> bool {
    if query.is_empty() {
        return true;
    }
    let text = fields.join(" ").to_lowercase();
    query.split_whitespace().all(|word| text.contains(word))
}

/// How many rows the list shows now.
pub fn shown(state: &Value) -> usize {
    state["shown"].as_u64().map_or(PAGE, |count| count as usize).clamp(PAGE, 5000)
}

/// Handles typing and scrolling to the end for a list that this extension filters itself.
/// `true` when the view has to be drawn again.
pub fn browse(op: &str, payload: &Value, state: &mut Value) -> bool {
    match op {
        SEARCH => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 400));
            state["shown"] = Value::Null;
        }
        MORE => state["shown"] = json!(shown(state) + PAGE),
        _ => return false,
    }
    true
}

pub fn local(millis: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(millis).single().filter(|_| millis > 0)
}

/// Date and time for people, or an empty text when the date is unknown.
pub fn stamp(millis: i64) -> String {
    local(millis).map(|at| at.format("%a, %b %-d, %Y, %H:%M").to_string()).unwrap_or_default()
}

/// At most `count` characters, with an ellipsis when something was cut.
pub fn shorten(text: &str, count: usize) -> String {
    let mut chars = text.chars();
    let start: String = chars.by_ref().take(count).collect();
    if chars.next().is_none() { start } else { format!("{}…", start.trim_end()) }
}

/// How long ago something was published, short enough for the end of a row.
pub fn ago(millis: i64) -> String {
    ago_at(millis, now())
}

fn ago_at(millis: i64, now: i64) -> String {
    let Some(at) = local(millis) else { return String::new() };
    match now.saturating_sub(millis) / 60_000 {
        minutes if minutes < 1 => "now".into(),
        minutes if minutes < 60 => format!("{minutes}m"),
        minutes if minutes < 24 * 60 => format!("{}h", minutes / 60),
        minutes if minutes < 7 * 24 * 60 => format!("{}d", minutes / (24 * 60)),
        minutes if minutes < 300 * 24 * 60 => at.format("%b %-d").to_string(),
        _ => at.format("%b %Y").to_string(),
    }
}

/// The parts of a simple news list that differ between extensions.
pub struct Board<'a> {
    pub title: &'a str,
    pub placeholder: &'a str,
    pub icon: &'a str,
    pub failed: &'a str,
    pub empty: (&'a str, &'a str),
}

/// A list of headlines with the summary of the selected one beside it. Items have `title`, `link`,
/// `published` and `summary` (Markdown), and may have `source` and `author`.
pub fn board(state: &mut Value, mut view: View, look: &Board, menu: Option<Value>, items: &[&Value]) -> Value {
    let error = state["error"].as_str().map(str::to_owned);
    let filled = error.is_none() && !items.is_empty();
    let children = if let Some(reason) = error {
        vec![failed(&mut view, look.failed, &reason)]
    } else if items.is_empty() {
        let ids = [refresh(&mut view)];
        vec![ui::empty("List.EmptyView", look.empty.0, look.empty.1, &ids)]
    } else {
        let again = refresh(&mut view);
        let mut rows = vec![];
        for (index, item) in items.iter().take(PAGE).enumerate() {
            let mut ids = link_ids(&mut view, ui::text(item, "link"));
            ids.push(again.clone());
            rows.push(headline(look.icon, index, item).actions(ids));
        }
        rows
    };
    let mut props = json!({"searchBarPlaceholder": look.placeholder, "isShowingDetail": filled});
    if let Some(menu) = menu {
        props["searchBarAccessory"] = menu;
    }
    view.finish(state, look.title, ui::node("List", props, children))
}

fn headline(icon: &str, index: usize, item: &Value) -> Row {
    let field = |name| ui::text(item, name);
    let (title, published) = (field("title"), item["published"].as_i64().unwrap_or_default());
    let summary = match field("summary") {
        "" => "*The feed has no summary for this item.*",
        text => text,
    };
    Row::new(format!("n{index}"), icon, title)
        .note(&ago(published))
        .words(&[field("source"), field("author"), &shorten(field("summary"), 500)])
        .pane(
            &format!("## {}\n\n{summary}", ui::escape_markdown(title)),
            &[("Source", field("source").into()), ("Author", field("author").into()), ("Published", stamp(published))],
        )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_reload_keeps_the_rows() {
        let mut state = json!({});
        keep(&mut state, Err("offline".into())).unwrap();
        assert_eq!(state["error"], "offline");
        keep(&mut state, Ok(json!([1]))).unwrap();
        assert!(state["error"].is_null());
        assert_eq!(keep(&mut state, Err("offline".into())), Err("offline".into()));
        assert_eq!(state["data"], json!([1]));
    }

    #[test]
    fn searching_needs_every_word() {
        assert!(matches("", &[]));
        assert!(matches("мир 🎉", &["Привет МИР", "x 🎉"]));
        assert!(!matches("a z", &["abc"]));
    }

    #[test]
    fn cutting_respects_characters() {
        assert_eq!(shorten("Встреча с командой", 8), "Встреча…");
        assert_eq!(shorten("🎉🎉", 2), "🎉🎉");
        assert_eq!(shorten("", 2), "");
    }

    #[test]
    fn unknown_dates_are_left_out() {
        assert_eq!((stamp(0), stamp(i64::MAX)), (String::new(), String::new()));
        assert!(stamp(1_798_027_200_000).contains("2026"));
    }

    #[test]
    fn ages_are_short() {
        let now = 1_798_027_200_000;
        let hour = 3_600_000;
        assert_eq!(ago_at(now + hour, now), "now");
        assert_eq!(ago_at(now - hour / 2, now), "30m");
        assert_eq!(ago_at(now - 5 * hour, now), "5h");
        assert_eq!(ago_at(now - 50 * hour, now), "2d");
        assert!(ago_at(now - 24 * 40 * hour, now).starts_with("Nov "));
        assert_eq!(ago_at(now - 24 * 700 * hour, now), "Jan 2025");
        assert_eq!(ago_at(0, now), "");
    }

    #[test]
    fn more_rows_come_in_pages() {
        let mut state = json!({});
        assert_eq!(shown(&state), 100);
        assert!(browse(MORE, &json!({}), &mut state));
        assert_eq!(shown(&state), 200);
        assert!(browse(SEARCH, &json!({"searchText": " Ab "}), &mut state));
        assert_eq!((shown(&state), query(&state)), (100, "ab".to_owned()));
        assert!(!browse(ACTION, &json!({}), &mut state));
    }
}
