//! Notifications of a Sourcegraph server, as a list and in the menu bar.
use super::{
    client::{Fault, Source},
    when, with_result, Step,
};
use crate::{
    kit::{self, Panel, Place},
    tray::Menu,
};
use serde_json::{json, Value};
use std::sync::{Mutex, PoisonError};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};

const FIRST: usize = 50;
const IN_MENU: usize = 12;
const SOURCES: [(&str, &str); 3] = [("all", "All Notifications"), ("personal", "Personal Notifications"), ("site", "Administrator Notifications")];
const PERSONAL: &str = "query Notifications($first: Int!, $personal: Boolean!) { currentUser { permissions { nodes { displayName } } notifications(includeDismissed: false, first: $first) @include(if: $personal) { totalCount nodes { id severity title message href lastOccurredAt } } } }";
const SITE: &str = "query SiteNotifications($first: Int!) { site { notifications(includeDismissed: false, first: $first) { totalCount nodes { id severity title message href lastOccurredAt } } } }";
const DISMISS: &str = "mutation Dismiss($id: ID!) { dismissNotification(id: $id) { id } }";
const PERMISSION: &str = "NOTIFICATIONS#READ";

/// Whether a version of Sourcegraph has notifications, which came with 8.3. Builds between
/// releases have no version number and count as new.
fn recent(version: &str) -> bool {
    let version = version.trim().trim_start_matches('v');
    let numbers: Vec<&str> = version.splitn(3, '.').collect();
    let [major, minor, rest] = numbers[..] else { return true };
    let patch: String = rest.chars().take_while(char::is_ascii_digit).collect();
    match (major.parse::<u32>(), minor.parse::<u32>(), patch.parse::<u32>()) {
        (Ok(0), Ok(0), Ok(0)) => true,
        (Ok(major), Ok(minor), Ok(_)) => (major, minor) >= (8, 3),
        _ => true,
    }
}

async fn supported(source: &Source) -> Result<(), Fault> {
    static KNOWN: Mutex<Vec<String>> = Mutex::new(vec![]);
    if KNOWN.lock().unwrap_or_else(PoisonError::into_inner).contains(&source.instance) {
        return Ok(());
    }
    let version = source.text("/__version").await?;
    if !recent(&version) {
        let version = kit::clip(&ui::clean_line(&version, 200), 40);
        return Err(format!("Notifications need Sourcegraph 8.3 or newer. This server runs {version}.").into());
    }
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).push(source.instance.clone());
    Ok(())
}

#[derive(Debug, Default)]
struct Inbox {
    items: Vec<Value>,
    count: u64,
    /// Administrator notifications were asked for and are not allowed.
    refused: bool,
}

impl Inbox {
    fn add(&mut self, part: &Value) {
        let nodes = kit::list(&part["nodes"]);
        self.count = self.count.saturating_add(part["totalCount"].as_u64().unwrap_or(0).max(nodes.len() as u64));
        self.items.extend(nodes.iter().cloned());
    }

    fn sort(&mut self) {
        let at = |item: &Value| chrono::DateTime::parse_from_rfc3339(ui::text(item, "lastOccurredAt")).map_or(0, |at| at.timestamp_millis());
        self.items.sort_by_key(|item| std::cmp::Reverse(at(item)));
    }
}

async fn load(source: &Source, wanted: &str, first: usize) -> Result<Inbox, Fault> {
    supported(source).await?;
    let mut inbox = Inbox::default();
    let data = source.graphql(PERSONAL, json!({"first": first, "personal": wanted != "site"})).await?;
    let user = &data["currentUser"];
    if user.is_null() {
        return Err(Fault::Token);
    }
    inbox.add(&user["notifications"]);
    if wanted != "personal" {
        if kit::list(&user["permissions"]["nodes"]).iter().any(|permission| permission["displayName"] == PERMISSION) {
            inbox.add(&source.graphql(SITE, json!({"first": first})).await?["site"]["notifications"]);
        } else {
            inbox.refused = wanted == "site";
        }
    }
    inbox.sort();
    Ok(inbox)
}

fn chosen(value: &str) -> &'static str {
    SOURCES.iter().find(|(name, _)| *name == value).map_or(SOURCES[0].0, |(name, _)| name)
}

fn link(source: &Source, item: &Value) -> Option<String> {
    let complete = |href: &str| ["/", "https://", "http://"].iter().any(|start| href.starts_with(start));
    Some(ui::text(item, "href")).filter(|href| complete(href)).and_then(|href| web::safe_link(&source.link(href)))
}

fn title(item: &Value) -> String {
    let title = kit::clip(&ui::clean_line(ui::text(item, "title"), 1000), 200);
    if title.is_empty() { "Notification".into() } else { title }
}

fn severity(item: &Value) -> (&'static str, &'static str) {
    match ui::text(item, "severity") {
        "DANGER" => ("Problem", "red"),
        "WARNING" => ("Warning", "orange"),
        "SUCCESS" => ("Success", "green"),
        _ => ("Information", "blue"),
    }
}

fn row(view: &mut View, source: &Source, item: &Value, refresh: &str) -> Value {
    let mut ids = vec![];
    let link = link(source, item);
    if let Some(link) = &link {
        ids.push(view.act("Open in Browser", "open", link.clone()));
        ids.push(view.act("Copy Link", "copy", link.clone()));
    }
    ids.push(view.act("Dismiss", "dismiss", item["id"].clone()));
    ids.push(refresh.to_owned());
    let (name, color) = severity(item);
    let mut lines = vec![Place::List.tags("Kind", &[(name.to_owned(), color)]), Place::List.label("Last occurred", &when(&item["lastOccurredAt"]))];
    if let Some(link) = &link {
        lines.push(Place::List.link("Link", "Open", link));
    }
    let title = title(item);
    let message = kit::clip(ui::text(item, "message"), 20_000).replace("![", "!\\[");
    let mut row = ui::list_item(ui::text(item, "id"), &title, "", Some(&when(&item["lastOccurredAt"])), ids);
    row["children"] = json!([kit::beside(&format!("## {}\n\n{message}", ui::escape_markdown(&title)), lines)]);
    row
}

async fn show(source: &Source, state: &mut Value) -> Result<Value, Fault> {
    let wanted = chosen(ui::text(state, "source"));
    let inbox = load(source, wanted, FIRST).await?;
    let mut view = View::default();
    let mut children = vec![kit::dropdown(&mut view, "Which notifications", wanted, "source", &kit::pairs(&SOURCES))];
    let refresh = view.act("Refresh", "refresh", Value::Null);
    view.shortcut(&refresh, "r", false);
    let rows: Vec<Value> = inbox.items.iter().take(FIRST).map(|item| row(&mut view, source, item, &refresh)).collect();
    let filled = !rows.is_empty();
    if filled {
        let shown = rows.len() as u64;
        let heading = if inbox.count > shown { format!("The latest {shown} of {}", inbox.count) } else { "Notifications".into() };
        children.push(ui::section(&heading, rows));
    } else if inbox.refused {
        children.push(ui::empty("List.EmptyView", "Not available for you", "Administrator notifications are only for administrators of this server.", &[refresh]));
    } else {
        children.push(ui::empty("List.EmptyView", "No new notifications", "You have seen everything.", &[refresh]));
    }
    let title = format!("Notifications on {}", source.name());
    let root = ui::node("List", json!({"isShowingDetail": filled, "searchBarPlaceholder": "Filter notifications"}), children);
    Ok(view.finish(state, &title, root))
}

pub async fn dismiss(source: &Source, id: &str) -> Result<(), Fault> {
    if id.is_empty() {
        return Err("This notification is no longer available".into());
    }
    source.graphql(DISMISS, json!({"id": id})).await.map(|_| ())
}

pub async fn handle(_ctx: &ExtensionContext, source: &Source, step: &Step<'_>, state: &mut Value) -> Result<Value, Fault> {
    match step.verb {
        "start" | "refresh" => show(source, state).await,
        "source" => {
            state["source"] = json!(chosen(kit::field(step.payload, "value")));
            show(source, state).await
        }
        "dismiss" => {
            dismiss(source, step.data.as_str().unwrap_or_default()).await?;
            let reply = show(source, state).await;
            with_result(state, reply, "Notification dismissed")
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn entries(menu: &mut Menu, source: &Source, inbox: &Inbox) {
    if inbox.refused {
        menu.label("Administrator notifications are not available for you");
    } else if inbox.items.is_empty() {
        menu.label("No new notifications");
    }
    for item in inbox.items.iter().take(IN_MENU) {
        let mut inner = Menu::new("", "");
        let message = kit::clip(&ui::clean_line(ui::text(item, "message"), 1000), 120);
        if !message.is_empty() {
            inner.label(&message);
        }
        if let Some(link) = link(source, item) {
            inner.link("Open in Browser", &link);
        }
        inner.action("Dismiss", json!({"dismiss": item["id"]}));
        let name = [kit::clip(&title(item), 80), when(&item["lastOccurredAt"])].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
        menu.submenu(&name, inner);
    }
    if inbox.count > IN_MENU as u64 {
        menu.label(&format!("And {} more", inbox.count - IN_MENU as u64));
    }
}

/// The menu. A problem is an entry in it, so that the item never disappears.
pub async fn menu(source: Result<Source, String>, wanted: &str) -> Menu {
    let source = match source {
        Ok(source) => source,
        Err(reason) => {
            let mut menu = Menu::new("", "Sourcegraph");
            menu.label(&reason);
            return menu;
        }
    };
    let inbox = if source.signed_in() { load(&source, chosen(wanted), IN_MENU).await } else { Err(Fault::Token) };
    let title = inbox.as_ref().ok().filter(|inbox| inbox.count > 0).map(|inbox| inbox.count.to_string()).unwrap_or_default();
    let mut menu = Menu::new(&title, &format!("Notifications on {}", source.name()));
    match &inbox {
        Ok(inbox) => entries(&mut menu, &source, inbox),
        Err(Fault::Token) if !source.signed_in() => menu.label("Add an access token in the extension settings"),
        Err(fault) => menu.label(&fault.clone().text()),
    }
    menu.separator();
    menu.command("All Notifications", "notificationsInstance");
    menu.link("Open Sourcegraph", &source.instance);
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_servers_are_told_apart() {
        for new in ["8.3.0", "v8.3.1", "9.0.0", "10.1.2", "0.0.0+dev", "420130_2026-12-18_8.3-c8d10e17b10e", "", "8.3.0-rc.1"] {
            assert!(recent(new), "{new}");
        }
        for old in ["8.2.9", "7.10.0", "v5.0.1\n"] {
            assert!(!recent(old), "{old}");
        }
    }

    #[test]
    fn the_newest_come_first() {
        let mut inbox = Inbox::default();
        inbox.add(&json!({"totalCount": 9, "nodes": [{"id": "a", "lastOccurredAt": "2026-01-01T00:00:00Z"}, {"id": "b", "lastOccurredAt": "bad"}]}));
        inbox.add(&json!({"nodes": [{"id": "c", "lastOccurredAt": "2026-02-01T00:00:00Z"}]}));
        inbox.add(&Value::Null);
        inbox.sort();
        assert_eq!(inbox.items.iter().map(|item| ui::text(item, "id")).collect::<Vec<_>>(), ["c", "a", "b"]);
        assert_eq!(inbox.count, 10);
        assert_eq!((chosen("site"), chosen("?")), ("site", "all"));
    }
}
