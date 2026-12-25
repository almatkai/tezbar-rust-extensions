//! A reader for RSS and Atom feeds.
mod feed;
mod library;

use crate::{
    markup::{Doc, ROOT},
    play::put,
    shared::{self, Step},
};
use chrono::{DateTime, Local, Offset, TimeZone, Utc};
use library::{Marks, Subscription};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const FILTER_FOR_MS: i64 = 15 * 60 * 1000;

fn with_icon(row: Value, feed: &Subscription) -> Value {
    shared::with_icon(row, if feed.icon.is_empty() { "Globe" } else { &feed.icon })
}

// ---- Subscriptions ----

fn feed_list(state: &mut Value, feeds: &[Subscription]) -> Value {
    let mut view = View::default();
    let add = view.action("Add Feed", "push", json!({"v": "add"}));
    if feeds.is_empty() {
        return shared::notice(state, view, "No subscriptions", "Add a feed to read its stories here.", &[add]);
    }
    let rows = feeds
        .iter()
        .enumerate()
        .map(|(index, feed)| {
            let screen = |name: &str| json!({"v": name, "url": feed.url});
            let mut actions = vec![view.action("View Stories", "push", stories_screen(Some(&feed.url)))];
            actions.extend(library::site(feed).map(|link| view.action("Open in Browser", "open", link)));
            actions.push(add.clone());
            actions.push(view.action("Rename Feed", "push", screen("rename")));
            actions.push(view.action("Duplicate Feed", "push", screen("duplicate")));
            actions.push(view.action("Set Time Zone", "push", screen("zone")));
            if index > 0 {
                actions.push(view.action("Move Up in List", "move", json!({"url": feed.url, "up": true})));
            }
            if index + 1 < feeds.len() {
                actions.push(view.action("Move Down in List", "move", json!({"url": feed.url, "up": false})));
            }
            actions.push(view.action("Copy Feed Address", "copy", feed.url.as_str()));
            actions.push(view.action("Remove Feed", "remove", json!({"url": feed.url, "title": feed.title})));
            let mut row = shared::row(&feed.url, &feed.title, "", std::slice::from_ref(&feed.link), &actions);
            if let (Some(zone), Some(notes)) = (&feed.time_zone, row["props"]["accessories"].as_array_mut()) {
                notes.insert(0, json!({"tag": zone, "tooltip": "Time zone for dates without one"}));
            }
            with_icon(row, feed)
        })
        .collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search for a feed", "actionIds": [add]}), rows);
    shared::finish(state, view, "Subscriptions", root)
}

// ---- Forms ----

/// What the user typed before a mistake, and the mistake.
struct Draft<'a> {
    values: &'a Value,
    wrong: Option<&'a str>,
}

fn form(state: &mut Value, feeds: &[Subscription], draft: &Draft) -> Value {
    let screen = shared::top(state);
    let feed = feeds.iter().find(|feed| screen["url"] == feed.url.as_str());
    let mut view = View::default();
    let field = |id: &str, title: &str, hint: &str, start: &str| {
        let text = draft.values[id].as_str().unwrap_or(start);
        json!({"id": id, "title": title, "placeholder": hint, "defaultValue": text})
    };
    let mark = |mut props: Value| {
        if let Some(wrong) = draft.wrong {
            put(&mut props, "error", wrong);
        }
        props
    };
    let node = |kind: &str, props: Value| ui::node(kind, props, vec![]);
    let kind = ui::text(&screen, "v").to_owned();
    let (title, focus, actions, nodes) = match (kind.as_str(), feed) {
        ("rename", Some(feed)) => {
            let mut actions = vec![view.submit("Rename", "rename", feed.url.as_str())];
            if feed.original_title.is_some() {
                actions.push(view.action("Restore Original Title", "restore", feed.url.as_str()));
            }
            let nodes = vec![
                node("Form.Description", json!({"title": "RSS Feed URL", "text": feed.url})),
                node("Form.TextField", mark(field("title", "Title", &feed.title, &feed.title))),
            ];
            ("Rename Feed", "title", actions, nodes)
        }
        ("duplicate", Some(feed)) => {
            let text = "Makes a second subscription. Change the address, for example for another section of the same site.";
            let nodes = vec![
                node("Form.Description", json!({"text": text})),
                node("Form.TextField", mark(field("url", "Feed URL", "https://example.org/feed.xml", &feed.url))),
                node("Form.TextField", field("title", "Title", &feed.title, &feed.title)),
            ];
            ("Duplicate Feed", "url", vec![view.submit("Duplicate Feed", "duplicate", feed.url.as_str())], nodes)
        }
        ("zone", Some(feed)) => {
            let now = Utc::now().naive_utc();
            let item = |value: &str, title: String| node("Form.Dropdown.Item", json!({"value": value, "title": title}));
            let mut zones = vec![item("local", "Local Time".into())];
            zones.extend(chrono_tz::TZ_VARIANTS.iter().map(|zone| {
                let offset = zone.offset_from_utc_datetime(&now).fix();
                item(zone.name(), format!("{} (UTC{offset})", zone.name()))
            }));
            let chosen = feed.time_zone.as_deref().unwrap_or("local");
            let menu = json!({"id": "timeZone", "title": "Time Zone", "defaultValue": chosen});
            let text = "Only for dates of this feed that name no time zone, such as 2026-01-01T12:00:00.";
            let nodes = vec![node("Form.Description", json!({"title": feed.title, "text": text})), ui::node("Form.Dropdown", menu, zones)];
            ("Set Time Zone", "timeZone", vec![view.submit("Save Time Zone", "zone", feed.url.as_str())], nodes)
        }
        ("rename" | "duplicate" | "zone", None) => {
            let back = view.action("Back to Subscriptions", "back", Value::Null);
            return shared::notice(state, view, "Feed not found", "This subscription was removed.", &[back]);
        }
        _ => {
            let nodes = vec![node("Form.TextField", mark(field("feedURL", "RSS Feed URL", "The address of a feed or of its website", "")))];
            ("Add Subscription", "feedURL", vec![view.submit("Subscribe", "subscribe", Value::Null)], nodes)
        }
    };
    shared::finish(state, view, title, ui::node("Form", json!({"actionIds": actions, "focusedFieldId": focus}), nodes))
}

/// A typed address goes back into the field, but not if it holds a password.
fn typed_again(values: &Value) -> Value {
    let mut kept = Map::new();
    for name in ["feedURL", "url", "title"] {
        let text = ui::bounded(ui::text(values, name), 4000);
        if !text.contains('@') || name == "title" {
            kept.insert(name.to_owned(), json!(text));
        }
    }
    Value::Object(kept)
}

// ---- Stories ----

fn stories_screen(url: Option<&str>) -> Value {
    json!({"v": "stories", "only": url, "q": "", "pages": 1, "filter": "all"})
}

struct Story<'a> {
    feed: &'a Subscription,
    entry: &'a Value,
    /// Milliseconds, or 0 if unknown.
    at: i64,
}

impl Story<'_> {
    fn id(&self) -> &str {
        ui::text(self.entry, "id")
    }

    /// Marks can also be under the link, as in older versions of the original.
    fn read_at(&self, marks: &Marks) -> Option<i64> {
        marks.get(self.id()).or_else(|| marks.get(ui::text(self.entry, "link"))).copied()
    }
}

/// All stories, the newest first.
fn stories(loaded: &library::Loaded) -> Vec<Story<'_>> {
    let mut stories: Vec<Story> = loaded
        .feeds
        .iter()
        .flat_map(|(feed, articles)| {
            let zone = feed.zone();
            let entries = shared::list(&articles["entries"]).iter();
            entries.map(move |entry| Story { feed, entry, at: feed::moment(ui::text(entry, "date"), zone).unwrap_or(0) })
        })
        .collect();
    stories.sort_by_key(|story| std::cmp::Reverse(story.at));
    stories
}

/// "5m ago", or the date after a month.
fn ago(at: i64, now: i64) -> String {
    let minutes = (now - at) / 60_000;
    match minutes {
        _ if at <= 0 => String::new(),
        ..-1 => shown_date(at),
        -1..=0 => "just now".into(),
        1..=59 => format!("{minutes}m ago"),
        60..=1439 => format!("{}h ago", minutes / 60),
        1440..=43_199 => format!("{}d ago", minutes / 1440),
        _ => shown_date(at),
    }
}

fn shown_date(at: i64) -> String {
    DateTime::from_timestamp_millis(at).map(|at| at.with_timezone(&Local).format("%-d %b %Y").to_string()).unwrap_or_default()
}

fn story_actions(view: &mut View, story: &Story, read: bool) -> Vec<String> {
    let target = json!({"id": story.id(), "feed": story.feed.url, "link": story.entry["link"]});
    let mut actions = vec![];
    if let Some(link) = web::safe_link(ui::text(story.entry, "link")) {
        actions.push(view.action("Open in Browser", "visit", target.clone()));
        if read {
            actions.push(view.action("Read Story", "read", target));
        }
        actions.push(view.action("Copy Link", "copy", link));
    } else if read {
        actions.push(view.action("Read Story", "read", target));
    }
    actions
}

/// Everything besides the stories that their list shows.
struct Shelf {
    feeds: Vec<Subscription>,
    marks: Marks,
    subtitle: bool,
}

fn story_list(state: &mut Value, loaded: &library::Loaded, shelf: &Shelf) -> Value {
    let screen = shared::top(state);
    let only = screen["only"].is_string();
    let mut filter = ui::text(&screen, "filter").to_owned();
    if !matches!(filter.as_str(), "read" | "unread") && !shelf.feeds.iter().any(|feed| feed.url == filter) {
        filter = "all".into();
    }
    let mut options = vec![("all", "All Subscriptions")];
    if shelf.feeds.len() > 1 && !only {
        options.extend(shelf.feeds.iter().map(|feed| (feed.url.as_str(), feed.title.as_str())));
    }
    options.extend([("read", "Read"), ("unread", "Unread")]);
    let query = ui::text(&screen, "q");
    let shown: Vec<Story> = stories(loaded)
        .into_iter()
        .filter(|story| match filter.as_str() {
            "all" => true,
            "read" => story.read_at(&shelf.marks).is_some(),
            "unread" => story.read_at(&shelf.marks).is_none(),
            url => story.feed.url == url,
        })
        .filter(|story| shared::matches(&format!("{} {}", ui::text(story.entry, "title"), story.feed.title), query))
        .collect();
    let mut view = View::default();
    let menu = view.dropdown("Subscription", &filter, "filter", options.into_iter());
    let refresh = view.action("Refresh Stories", "refresh", Value::Null);
    let add = (!only).then(|| view.action("Add Feed", "push", json!({"v": "add"})));
    let general: Vec<String> = [refresh.clone()].into_iter().chain(add).collect();
    let (count, pagination) = shared::page(state, shown.len());
    let now = Utc::now().timestamp_millis();
    let mut rows: Vec<Value> = shown
        .iter()
        .take(count)
        .enumerate()
        .map(|(index, story)| {
            let mut actions = story_actions(&mut view, story, !ui::text(story.entry, "html").is_empty());
            actions.extend(general.iter().cloned());
            let mut notes = vec![];
            if let Some(at) = story.read_at(&shelf.marks) {
                notes.push(json!({"icon": "Checkmark", "tooltip": format!("Read on {}", shown_date(at))}));
            }
            let mut time = json!({"text": ago(story.at, now)});
            if story.at > state["seen"][story.feed.url.as_str()].as_i64().unwrap_or(0) {
                put(&mut time, "icon", json!({"source": "\u{25cf}", "tintColor": "green"}));
                put(&mut time, "tooltip", "New since you last looked");
            }
            notes.push(time);
            let subtitle = if shelf.subtitle { story.feed.title.as_str() } else { "" };
            let mut row = shared::row(&format!("s{index}"), ui::text(story.entry, "title"), subtitle, &[], &actions);
            put(&mut row["props"], "accessories", notes);
            with_icon(row, story.feed)
        })
        .collect();
    if rows.is_empty() {
        let (title, text) = match loaded.failed.first() {
            Some((_, reason)) if loaded.feeds.is_empty() => ("Stories", format!("Could not load: {reason}")),
            _ if query.trim().is_empty() && filter == "all" => ("No stories", "The feed has no stories at the moment.".into()),
            _ => ("No stories", "No story fits the search and the filter.".into()),
        };
        rows.push(ui::empty("List.EmptyView", title, &text, &general));
    }
    let props = json!({
        "searchBarPlaceholder": "Search the stories", "actionIds": general, "searchBarAccessory": menu, "pagination": pagination,
    });
    let title = shelf.feeds.iter().find(|feed| screen["only"] == feed.url.as_str()).map_or("All Stories", |feed| feed.title.as_str());
    shared::finish(state, view, title, ui::node("List", props, rows))
}

fn story_page(state: &mut Value, loaded: &library::Loaded) -> Value {
    let screen = shared::top(state);
    let found = stories(loaded).into_iter().find(|story| screen["id"] == story.id() && screen["feed"] == story.feed.url.as_str());
    let mut view = View::default();
    let Some(story) = found else {
        let back = view.action("Back to Stories", "back", Value::Null);
        return shared::notice(state, view, "Story not found", "The feed no longer has this story.", &[back]);
    };
    let title = ui::text(story.entry, "title");
    let body = Doc::html(ui::text(story.entry, "html")).markdown(ROOT, true);
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(title), body);
    let facts = shared::labels("Detail", &[("Feed", story.feed.title.clone()), ("Published", if story.at > 0 { shown_date(story.at) } else { String::new() })]);
    let actions = story_actions(&mut view, &story, false);
    shared::finish(state, view, title, shared::detail(&markdown, &actions, facts))
}

/// Draws a screen with stories, loading them if needed.
async fn draw_stories(ctx: &ExtensionContext, payload: &Value, state: &mut Value, fresh: bool) -> CoreResult {
    let screen = shared::top(state);
    let all = library::feeds(ctx).await?;
    let only = if screen["v"] == "story" { &screen["feed"] } else { &screen["only"] };
    let feeds: Vec<Subscription> = match only.as_str() {
        Some(url) => all.into_iter().filter(|feed| feed.url == url).collect(),
        None => all,
    };
    if feeds.is_empty() {
        return Ok(feed_list(state, &[]));
    }
    let loaded = library::load_all(ctx, &feeds, fresh).await;
    if screen["v"] == "story" {
        return Ok(story_page(state, &loaded));
    }
    let known = |state: &Value| feeds.iter().all(|feed| state["seen"].get(&feed.url).is_some());
    if fresh || !known(state) {
        let mut newest = Map::new();
        for story in stories(&loaded).iter().filter(|story| story.at > 0) {
            newest.entry(story.feed.url.clone()).or_insert(json!(story.at));
        }
        let before = library::swap_seen(ctx, newest).await;
        let seen: Map<String, Value> = feeds.iter().map(|feed| (feed.url.clone(), json!(before.get(&feed.url).copied().unwrap_or(0)))).collect();
        put(state, "seen", seen);
    }
    let shelf = Shelf { feeds, marks: library::read_marks(ctx).await, subtitle: payload["preferences"]["showSubtitle"] != false };
    let reply = story_list(state, &loaded, &shelf);
    let failed: Vec<String> = loaded.failed.iter().take(3).map(|(title, reason)| format!("{title}: {reason}")).collect();
    if failed.is_empty() || loaded.feeds.is_empty() {
        return Ok(reply);
    }
    let more = loaded.failed.len() - failed.len();
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    Ok(shared::with_notice(reply, &format!("Not loaded: {}{more}", failed.join("; ")), false))
}

// ---- Actions ----

/// Replaces the form on top with `screen`, or goes back to the screen below it.
fn leave_form(state: &mut Value, screen: Option<Value>) {
    if let Some(nav) = state["nav"].as_array_mut() {
        if nav.len() > 1 {
            nav.pop();
        }
        nav.extend(screen);
    }
}

/// The notice for the next screen, or an error that belongs to the open form.
async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<Result<Option<String>, String>, String> {
    let Some((verb, data)) = ui::route(state, payload) else { return Ok(Ok(None)) };
    let values = &payload["formValues"];
    let url = data.as_str().or(data["url"].as_str()).unwrap_or_default();
    Ok(match verb.as_str() {
        "subscribe" => match library::subscribe(ctx, ui::text(values, "feedURL")).await {
            Ok(feed) => {
                leave_form(state, Some(stories_screen(Some(&feed.url))));
                Ok(Some(format!("Subscribed to {}", feed.title)))
            }
            Err(reason) => Err(reason),
        },
        "duplicate" => match library::duplicate(ctx, url, ui::text(values, "url"), ui::text(values, "title")).await {
            Ok(feed) => {
                leave_form(state, None);
                Ok(Some(format!("Added {}", feed.title)))
            }
            Err(reason) => Err(reason),
        },
        "rename" => {
            let title = ui::clean_line(ui::text(values, "title"), 300);
            if title.is_empty() {
                return Ok(Err("Enter a title".into()));
            }
            library::edit(ctx, url, move |feed| {
                if feed.title != title {
                    feed.original_title.get_or_insert(std::mem::take(&mut feed.title));
                    feed.title = title;
                }
            })
            .await?;
            leave_form(state, None);
            Ok(Some("Feed renamed".into()))
        }
        "restore" => {
            library::edit(ctx, url, |feed| {
                if let Some(title) = feed.original_title.take() {
                    feed.title = title;
                }
            })
            .await?;
            leave_form(state, None);
            Ok(Some("Original title restored".into()))
        }
        "zone" => {
            let zone = ui::text(values, "timeZone").parse::<chrono_tz::Tz>().ok().map(|zone| zone.name().to_owned());
            let shown = zone.clone().unwrap_or_else(|| "Local Time".into());
            library::edit(ctx, url, move |feed| feed.time_zone = zone).await?;
            leave_form(state, None);
            Ok(Some(format!("Time zone: {shown}")))
        }
        "move" => {
            library::shift(ctx, url, data["up"] == true).await?;
            Ok(None)
        }
        "remove" => {
            let title = format!("Remove {}?", ui::text(&data, "title"));
            if !shared::confirm(ctx, &title, "You will no longer see its stories. This cannot be undone.", "Remove").await? {
                return Ok(Ok(None));
            }
            library::remove(ctx, url).await?;
            Ok(Some("Feed removed".into()))
        }
        "filter" => {
            let filter = ui::bounded(ui::text(values, "value"), 4000);
            let kept = json!({"value": filter, "at": Utc::now().timestamp_millis()});
            if let Some(screen) = state["nav"].as_array_mut().and_then(|nav| nav.last_mut()) {
                put(screen, "filter", filter);
                put(screen, "pages", 1);
            }
            shared::remember(ctx, Map::from_iter([("filter".to_owned(), kept)])).await;
            Ok(None)
        }
        "visit" | "read" => {
            if verb == "visit" {
                ui::open_url(ctx, ui::text(&data, "link")).await?;
            } else if let Some(nav) = state["nav"].as_array_mut() {
                nav.push(json!({"v": "story", "id": data["id"], "feed": data["feed"]}));
            }
            match library::mark_read(ctx, ui::text(&data, "id"), Utc::now().timestamp_millis()).await {
                Ok(()) => Ok(None),
                Err(reason) => Ok(Some(reason)),
            }
        }
        _ => Ok(None),
    })
}

async fn first(ctx: &ExtensionContext, command: &str) -> Value {
    match command {
        "feeds" => json!({"v": "feeds"}),
        "subscription-form" => json!({"v": "add"}),
        _ => {
            let mut screen = stories_screen(None);
            let kept = shared::kept(ctx, "filter").await;
            let age = Utc::now().timestamp_millis() - kept["at"].as_i64().unwrap_or(0);
            if let Some(filter) = kept["value"].as_str().filter(|_| (0..FILTER_FOR_MS).contains(&age)) {
                put(&mut screen, "filter", filter);
            }
            screen
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let root = if op == "extension:run-command" || !state["nav"].is_array() { first(ctx, command).await } else { Value::Null };
    let (mut fresh, mut notice) = (false, None);
    match shared::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show(new) => fresh = new,
        Step::Other => match act(ctx, payload, state).await? {
            Ok(said) => notice = said,
            Err(wrong) => {
                let feeds = library::feeds(ctx).await?;
                let values = typed_again(&payload["formValues"]);
                return Ok(form(state, &feeds, &Draft { values: &values, wrong: Some(&wrong) }));
            }
        },
    }
    let screen = shared::top(state);
    let reply = match ui::text(&screen, "v") {
        "feeds" => feed_list(state, &library::feeds(ctx).await?),
        "stories" | "story" => draw_stories(ctx, payload, state, fresh).await?,
        _ => form(state, &library::feeds(ctx).await?, &Draft { values: &Value::Null, wrong: None }),
    };
    Ok(match notice {
        // A failed load has its own notice, which matters more.
        Some(text) if reply["effects"].is_null() => shared::with_notice(reply, &text, true),
        _ => reply,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_short() {
        let now = 1_798_027_200_000;
        for (minutes, text) in [(0, "just now"), (5, "5m ago"), (125, "2h ago"), (3000, "2d ago")] {
            assert_eq!(ago(now - minutes * 60_000, now), text);
        }
        assert_eq!(ago(0, now), "");
        assert!(ago(now - 90 * 86_400_000, now).ends_with("2026") && !ago(now + 86_400_000, now).contains("ago"));
        assert_eq!(ago(i64::MAX, now), "");
    }

    #[test]
    fn a_password_never_returns_to_the_form() {
        let kept = typed_again(&json!({"feedURL": "https://ann:secret@e.org/x", "title": "a@b", "odd": "x"}));
        assert_eq!(kept, json!({"url": "", "title": "a@b"}));
    }
}
