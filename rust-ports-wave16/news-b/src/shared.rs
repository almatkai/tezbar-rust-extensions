//! What the extensions of this lane have in common: rows, lists, notices and saved choices.
use crate::{feed, markup};
use chrono::{DateTime, Local, TimeZone, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::{self, Reply}};

pub const RUN: &str = "extension:run-command";
pub const ACTION: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";
pub const MORE: &str = "extension:load-more";
pub const REFRESH: &str = "extension:refresh-session";
/// Rows of a list that has no further pages.
pub const PAGE: usize = 100;
/// A search waits this long, so that typing a word sends one request instead of one per letter.
pub const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
/// All panes of a list together stay well below the 2 MB the app accepts for one view.
const PANE_CHARS: usize = 300_000;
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

/// The id of something, which services give as a number or as text.
pub fn id(value: &Value) -> String {
    match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => ui::bounded(text, 2000),
        _ => String::new(),
    }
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
    let request = web::Request::get(url).header("Accept", "application/json").limit(10 * 1024 * 1024).timeout(15);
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
        saved[key] = value;
        Ok(())
    })
    .await;
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "type": "warning",
        "title": title,
        "message": message,
        "buttons": ["Cancel", button],
        "cancelId": 0,
        "defaultId": 0,
        "primaryAction": {"title": button, "style": "destructive"},
    });
    let answer = ctx.host("host.dialog.confirm", question).await?;
    Ok(answer["response"] == 1 || answer == true || answer["confirmed"] == true)
}

/// What the actions do that every extension has.
pub async fn common(ctx: &ExtensionContext, verb: &str, data: &Value) -> CoreResult {
    let text = data.as_str().unwrap_or_default();
    match verb {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Copied").await,
        "settings" => settings(ctx).await,
        _ => Ok(sdk::unchanged()),
    }
}

/// Adds a success notice to a view.
pub fn with_notice(mut view: Value, text: &str) -> Value {
    view["effects"] = ui::toast(text, "", true)["effects"].take();
    view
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

pub fn open_action(view: &mut View, title: &str, link: &str) -> Option<String> {
    (!link.is_empty()).then(|| view.action(title, "open", link))
}

/// Open and copy actions for a row, or none when the source gave no usable address.
pub fn link_ids(view: &mut View, link: &str) -> Vec<String> {
    let Some(open) = open_action(view, "Open in Browser", link) else { return vec![] };
    let copy = view.action("Copy Link", "copy", link);
    key(view, &copy, "c", &["cmd", "shift"]);
    vec![open, copy]
}

/// The message in place of rows after a failure, with a way to try again.
pub fn failed(view: &mut View, title: &str, reason: &str) -> Value {
    let mut ids = vec![refresh(view)];
    // Only some failures have to do with the settings, and most extensions here have none.
    if reason.contains("settings") {
        ids.push(view.action("Open Settings", "settings", Value::Null));
    }
    ui::empty("List.EmptyView", title, &format!("{reason}\n\nPress Refresh to try again."), &ids)
}

/// The screen of a command that needs something from the settings first.
pub fn setup(state: &mut Value, name: &str, text: &str, link: Option<(&str, &str)>) -> Value {
    let mut view = View::default();
    let mut ids = vec![view.action("Open Settings", "settings", Value::Null)];
    ids.extend(link.and_then(|(title, target)| open_action(&mut view, title, target)));
    let empty = ui::empty("List.EmptyView", &format!("Set up {name}"), text, &ids);
    view.finish(state, name, ui::node("List", json!({}), vec![empty]))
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

    pub fn subtitle(mut self, text: &str) -> Self {
        self.props["subtitle"] = json!(text);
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

    /// More words the app's own filter should find the row by.
    pub fn words(mut self, words: &[&str]) -> Self {
        self.props["keywords"] = json!(words);
        self
    }

    /// The text beside the list. Facts are made for a page; inside a list they have longer names.
    pub fn pane(mut self, markdown: &str, facts: Vec<Value>) -> Self {
        fn rename(mut node: Value) -> Value {
            node["type"] = json!(format!("List.Item.{}", ui::text(&node, "type")));
            let children = list(&node["children"]).iter().cloned().map(rename).collect();
            node["children"] = children;
            node
        }
        let below = if facts.is_empty() { vec![] } else { vec![rename(ui::node("Detail.Metadata", json!({}), facts))] };
        self.children = vec![ui::node("List.Item.Detail", json!({"markdown": markdown}), below)];
        self
    }

    pub fn actions(mut self, ids: Vec<String>) -> Value {
        self.props["actionIds"] = json!(ids);
        ui::node("List.Item", self.props, self.children)
    }
}

/// One line of facts, or nothing when the source left it out.
pub fn fact(title: &str, text: &str) -> Option<Value> {
    (!text.is_empty()).then(|| ui::node("Detail.Metadata.Label", json!({"title": title, "text": text}), vec![]))
}

pub fn tags(title: &str, names: &[Value]) -> Option<Value> {
    let tag = |name: &str| ui::node("Detail.Metadata.TagList.Item", json!({"text": name}), vec![]);
    let all: Vec<_> = names.iter().filter_map(Value::as_str).filter(|name| !name.is_empty()).map(tag).collect();
    (!all.is_empty()).then(|| ui::node("Detail.Metadata.TagList", json!({"title": title}), all))
}

pub fn web_link(title: &str, text: &str, target: &str) -> Option<Value> {
    let target = web::safe_link(target)?;
    Some(ui::node("Detail.Metadata.Link", json!({"title": title, "text": text, "target": target}), vec![]))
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

/// How much of a text fits into the pane when the list has this many rows.
pub fn pane_text(text: &str, rows: usize) -> String {
    let limit = (PANE_CHARS / rows.max(1)).clamp(400, 8000);
    let cut = shorten(text, limit);
    if cut.len() < text.len() { format!("{cut}\n\n*The text continues.*") } else { cut }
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

/// The parts of a list of headlines that differ between extensions.
#[derive(Default)]
pub struct Board<'a> {
    pub title: &'a str,
    pub placeholder: &'a str,
    pub icon: &'a str,
    pub failed: &'a str,
    pub empty: (&'a str, &'a str),
    /// The menu beside the search field.
    pub menu: Option<Value>,
    /// The service searches, not the app.
    pub search: bool,
    pub more: bool,
    /// Whether the summaries are shown, where the user can hide them.
    pub pane: Option<bool>,
    /// More actions for a row, or for the screen without rows, which gets `Null`.
    pub extra: Option<fn(&mut View, &Value) -> Vec<String>>,
}

/// A list of headlines with the summary of the selected one beside it. Items have `title`, `link`,
/// `published` in milliseconds and `summary` as Markdown, and may have `source`, `author`, `tags`,
/// `icon`, `picture`, and `date` for a day without a time.
pub fn board(state: &mut Value, mut view: View, look: Board, items: &[&Value]) -> Value {
    let error = state["error"].as_str().map(str::to_owned);
    let filled = error.is_none() && !items.is_empty();
    let pane = look.pane.unwrap_or(true);
    let children = if let Some(reason) = error {
        vec![failed(&mut view, look.failed, &reason)]
    } else if items.is_empty() {
        let mut ids = vec![refresh(&mut view)];
        ids.extend(look.extra.map(|extra| extra(&mut view, &Value::Null)).unwrap_or_default());
        vec![ui::empty("List.EmptyView", look.empty.0, look.empty.1, &ids)]
    } else {
        let mut every = vec![];
        if look.pane.is_some() {
            every.push(view.action(if pane { "Hide Details" } else { "Show Details" }, "pane", !pane));
        }
        every.push(refresh(&mut view));
        let mut rows = vec![];
        for (index, item) in items.iter().enumerate() {
            let mut ids = link_ids(&mut view, ui::text(item, "link"));
            ids.extend(look.extra.map(|extra| extra(&mut view, item)).unwrap_or_default());
            ids.extend_from_slice(&every);
            rows.push(headline(look.icon, index, item, items.len()).actions(ids));
        }
        rows
    };
    let mut props = json!({"searchBarPlaceholder": look.placeholder, "isShowingDetail": filled && pane, "__hasMore": filled && look.more});
    if look.search {
        props["filtering"] = json!(false);
        props["__hasServerSearch"] = json!(true);
    }
    if let Some(menu) = look.menu {
        props["searchBarAccessory"] = menu;
    }
    view.finish(state, look.title, ui::node("List", props, children))
}

fn headline(icon: &str, index: usize, item: &Value, rows: usize) -> Row {
    let field = |name| ui::text(item, name);
    let (title, published) = (field("title"), item["published"].as_i64().unwrap_or_default());
    let summary = match field("summary") {
        "" => "*There is no summary of this article.*",
        text => text,
    };
    let picture = markup::image("", field("picture")).map(|image| format!("{image}\n\n")).unwrap_or_default();
    let date = if field("date").is_empty() { stamp(published) } else { field("date").to_owned() };
    let facts = [
        fact("Source", field("source")),
        fact("Author", field("author")),
        fact("Published", &date),
        fact("Section", field("section")),
        tags("Keywords", list(&item["tags"])),
    ];
    Row::new(format!("n{index}"), if field("icon").is_empty() { icon } else { field("icon") }, title)
        .note(&ago(published))
        .words(&[field("source"), field("author"), field("section"), &shorten(field("summary"), 300)])
        .pane(
            &format!("## {}\n\n{picture}{}", ui::escape_markdown(title), pane_text(summary, rows)),
            facts.into_iter().flatten().collect(),
        )
}

/// A command that shows one public feed.
pub async fn feed_command(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value, url: &str, look: Board<'_>) -> CoreResult {
    match op {
        RUN => *state = json!({}),
        REFRESH => {}
        ACTION => match ui::route(state, payload) {
            Some((verb, data)) if verb != "refresh" => return common(ctx, &verb, &data).await,
            Some(_) => {}
            None => return Ok(feed_board(state, View::default(), look)),
        },
        _ => return Ok(sdk::unchanged()),
    }
    load_feed(state, url).await?;
    Ok(feed_board(state, View::default(), look))
}

pub async fn load_feed(state: &mut Value, url: &str) -> Result<(), String> {
    let loaded = feed::load(url, 6 * 1024 * 1024).await;
    keep(state, loaded.map(|entries| entries.iter().take(PAGE).map(story).collect()))
}

pub fn feed_board(state: &mut Value, view: View, look: Board) -> Value {
    let news = state["data"].take();
    let reply = board(state, view, look, &list(&news).iter().collect::<Vec<_>>());
    state["data"] = news;
    reply
}

fn story(entry: &feed::Entry) -> Value {
    json!({
        "title": entry.title,
        "link": entry.link,
        "author": entry.author,
        "published": entry.published,
        "summary": shorten(&markup::markdown(entry.html()), 8000),
        "tags": entry.tags.iter().take(5).collect::<Vec<_>>(),
        "icon": entry.icon,
        "picture": entry.picture,
    })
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
    fn cutting_respects_characters() {
        assert_eq!(shorten("Встреча с командой", 8), "Встреча…");
        assert_eq!(shorten("🎉🎉", 2), "🎉🎉");
        assert_eq!(shorten("", 2), "");
        assert_eq!(pane_text("Ж🎉", 100), "Ж🎉");
        assert!(pane_text(&"🎉".repeat(5000), 100).ends_with("continues.*"));
        assert!(pane_text(&"🎉".repeat(50_000), 300).len() * 300 < 1_400_000);
    }

    #[test]
    fn ages_are_short_and_unknown_dates_are_left_out() {
        let now = 1_798_027_200_000;
        let hour = 3_600_000;
        assert_eq!(ago_at(now + hour, now), "now");
        assert_eq!(ago_at(now - hour / 2, now), "30m");
        assert_eq!(ago_at(now - 5 * hour, now), "5h");
        assert_eq!(ago_at(now - 50 * hour, now), "2d");
        assert!(ago_at(now - 24 * 40 * hour, now).starts_with("Nov "));
        assert_eq!(ago_at(now - 24 * 700 * hour, now), "Jan 2025");
        assert_eq!((ago_at(0, now), stamp(0), stamp(i64::MAX)), Default::default());
        assert!(stamp(now).contains("2026"));
    }

    #[test]
    fn facts_get_the_names_of_their_place() {
        let facts = [fact("A", "b"), fact("C", ""), tags("T", &[json!("x"), json!(""), json!(3)]), tags("U", &[])];
        let row = Row::new("1", "", " ").pane("m", facts.into_iter().flatten().collect()).actions(vec![]);
        assert_eq!(row["props"]["title"], "Untitled");
        let below = &row["children"][0]["children"][0];
        assert_eq!(below["type"], "List.Item.Detail.Metadata");
        assert_eq!(list(&below["children"]).len(), 2);
        assert_eq!(below["children"][1]["children"][0]["type"], "List.Item.Detail.Metadata.TagList.Item");
        assert_eq!(below["children"][1]["children"][0]["props"]["text"], "x");
    }
}
