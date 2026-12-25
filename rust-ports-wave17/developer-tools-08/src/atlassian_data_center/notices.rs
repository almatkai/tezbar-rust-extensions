//! Notifications of the Jira plugin "Notifications for Jira". Many servers do not have it; that is
//! remembered per server, so that the issue search does not ask again each time.
use super::api::{self, Site, Trouble};
use super::when;
use crate::kit::{self, array, text, After, Fault, Page, Row, View};
use super::{heading, page_size, panel, panel_action};
use chrono::{Local, TimeDelta};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component, ExtensionContext};
use tezbar_port_kit::ui;

const LIST: &str = "/plugins/servlet/nfj/Notification";
const PLUGIN: &str = "https://marketplace.atlassian.com/apps/1217434/notifications-in-jira-desktop-and-icon-alerts";
/// Under this name the address of a server without the plugin is kept.
const MISSING: &str = "server-without-notifications";

async fn page(site: &Site, start: u64, size: u64) -> Result<Value, Trouble> {
    site.get(LIST, &[("offSet", start.to_string()), ("limit", size.to_string())]).await
}

/// How many are unread; none if the server cannot say.
pub async fn unread(ctx: &ExtensionContext, site: &Site) -> u64 {
    if kit::remembered(ctx, MISSING).await.as_deref() == Some(&site.base) {
        return 0;
    }
    match page(site, 0, 1).await {
        Ok(answer) => answer["unreadNotificationsCount"].as_u64().unwrap_or_default(),
        Err(trouble) => {
            if trouble.status == 404 {
                // Only saves the next search one request.
                let _ = kit::remember(ctx, MISSING, json!(site.base)).await;
            }
            0
        }
    }
}

pub async fn load(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
    let site = Site::jira(payload)?;
    let known = kit::remembered(ctx, MISSING).await.as_deref() == Some(&site.base);
    screen["missing"] = json!(known && screen["again"] != true);
    for (field, value) in [("rows", json!([])), ("total", json!(0)), ("next", Value::Null)] {
        screen[field] = value;
    }
    if screen["missing"] == true {
        return Ok(());
    }
    match fetch(payload, screen, 0).await {
        Err(trouble) if trouble.status == 404 => {
            kit::remember(ctx, MISSING, json!(site.base)).await?;
            screen["missing"] = json!(true);
        }
        Err(trouble) => return Err(trouble.fault),
        Ok(()) if known => kit::remember(ctx, MISSING, Value::Null).await?,
        Ok(()) => {}
    }
    Ok(())
}

/// Adds the notifications from `start` on.
pub async fn fetch(payload: &Value, screen: &mut Value, start: u64) -> Result<(), Trouble> {
    let site = Site::jira(payload).map_err(|fault| Trouble { status: 0, fault })?;
    let answer = page(&site, start, page_size(payload)).await?;
    let found = api::rows(&answer, "notificationsList").map_err(|fault| Trouble { status: 0, fault })?;
    let row = |n: &Value| {
        let children = array(&n["notificationsChildList"]).iter().map(|child| format!("- {}", text(child, "content")));
        json!({
            "id": api::id(&n["notificationId"]), "number": n["notificationId"], "title": n["title"], "key": n["issueKey"], "user": n["actionUser"],
            "about": n["desktopNotificationContent"].as_str().or(n["content"].as_str()), "children": children.collect::<Vec<_>>().join("\n"),
            "date": n["date"], "at": n["longDate"], "unread": n["state"] == 0,
            "url": site.link(&format!("/browse/{}", encode_component(text(n, "issueKey")))),
        })
    };
    let end = start + found.len() as u64;
    let total = answer["count"].as_u64().unwrap_or(end);
    api::append(&mut screen["rows"], found.iter().map(row).collect(), "id");
    screen["total"] = json!(total);
    screen["next"] = if !found.is_empty() && end < total { json!(end) } else { Value::Null };
    Ok(())
}

fn draw_row(screen: &Value, row: &Value, view: &mut View) -> Value {
    let unread = row["unread"] == true;
    let data = json!({"number": row["number"], "url": row["url"], "unread": unread});
    let mut actions = vec![view.action("Open in Browser", "open-notice", data.clone())];
    actions.push(if unread { view.action("Mark as Read", "read", data) } else { view.action("Mark as Unread", "unread", data) });
    actions.push(view.action("Mark All as Read", "read-all", Value::Null));
    actions.push(panel_action(view, screen));
    actions.push(kit::refresh(view));
    let accessories = vec![kit::note(text(row, "date")), kit::tag(if unread { "Unread" } else { "" }, "blue")];
    let icon = kit::glyph(if unread { "●" } else { "○" }, if unread { "blue" } else { "secondarytext" });
    let mut item = Row { id: text(row, "id"), title: text(row, "title"), subtitle: text(row, "about"), icon, accessories, actions }.build();
    let facts = [("Issue", text(row, "key").to_owned()), ("From", text(row, "user").to_owned()), ("Date", super::stamp(&row["at"]))];
    panel(screen, &mut item, text(row, "title"), &facts);
    if let Some(shown) = item.pointer_mut("/children/0/props/markdown") {
        let about = format!("{}\n\n{}\n\n{}", shown.as_str().unwrap_or_default(), kit::prose(text(row, "about")), kit::prose(text(row, "children")));
        *shown = json!(ui::bounded(about.trim(), 3000));
    }
    item
}

/// Whether the filter finds the row; `read` and `unread` are states.
fn fits(query: &str, row: &Value) -> bool {
    match query.trim().to_lowercase().as_str() {
        "unread" => row["unread"] == true,
        "read" => row["unread"] != true,
        _ => kit::fits(query, &[text(row, "title"), text(row, "key"), text(row, "user")].join(" ")),
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::chosen(screen, |row| fits(text(screen, "query"), row));
    let today = Local::now().date_naive();
    let yesterday = today - TimeDelta::days(1);
    let mut groups: [(&str, Vec<Value>); 3] = [("Today", vec![]), ("Yesterday", vec![]), ("Earlier", vec![])];
    for row in &found {
        let place = match when(&row["at"]).map(|t| t.date_naive()) {
            Some(day) if day >= today => 0,
            Some(day) if day == yesterday => 1,
            _ => 2,
        };
        groups[place].1.push(draw_row(screen, row, view));
    }
    let mut children: Vec<Value> = groups.into_iter().filter(|(_, rows)| !rows.is_empty()).map(|(title, rows)| ui::section(&format!("{title} ({})", rows.len()), rows)).collect();
    let details = screen["panel"] == true && !children.is_empty();
    if children.is_empty() {
        let (title, message, mut actions) = if screen["missing"] == true {
            let message = "This Jira server does not have the plugin “Notifications for Jira”, which this list comes from.";
            ("Notifications Not Available", message, vec![view.action("View the Plugin", "open", PLUGIN)])
        } else if array(&screen["rows"]).is_empty() {
            ("No Notifications", "You have no notifications.", vec![])
        } else {
            ("No Results", "No notification on this page has these words. Clear the filter to see more.", vec![])
        };
        actions.push(if screen["missing"] == true { view.action("Check Again", "refresh", Value::Null) } else { kit::refresh(view) });
        children.push(ui::empty("List.EmptyView", title, message, &actions));
    }
    let mut props = kit::searched("Filter by title, key, person, “read” or “unread”", screen, more || !screen["next"].is_null());
    props["isShowingDetail"] = json!(details);
    let title = if array(&screen["rows"]).is_empty() { "Notifications".to_owned() } else { heading("Notifications", screen) };
    Page::new(title, kit::list(children, props))
}

/// From the issue search to the notifications. Jira then no longer counts them as new.
pub async fn enter(payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    // This only resets a number in the title bar of Jira, so it may fail quietly.
    let _ = Site::jira(payload)?.change(Method::POST, "/plugins/servlet/nfj/NotificationsCounter", Some(json!({})), true).await;
    screen["unread"] = Value::Null;
    Ok(After::Push(json!({"kind": "notices", "local": true})))
}

pub async fn act(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value) -> Result<After, Fault> {
    let site = Site::jira(payload)?;
    if verb == "open-notice" {
        ui::open_url(ctx, text(data, "url")).await?;
        if data["unread"] != true {
            return Ok(After::Stay);
        }
    }
    let number = &data["number"];
    let (path, body, said) = match verb {
        "read-all" => {
            let message = "All your notifications in Jira will be marked as read, also those that are not on screen.";
            if !kit::confirm(ctx, "Mark All as Read?", message, "Mark All as Read").await? {
                return Ok(After::Stay);
            }
            ("MarkNotificationsAsRead", json!({}), "Marked All as Read")
        }
        "unread" => ("NotificationState", json!({"state": true, "notificationId": number}), "Marked as Unread"),
        _ => ("MarkNotificationsAsRead", json!({"isRead": 1, "notificationId": number}), "Marked as Read"),
    };
    site.change(Method::POST, &format!("/plugins/servlet/nfj/{path}"), Some(body), true).await?;
    Ok(After::Changed(said.into(), String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_knows_states_and_words() {
        let row = json!({"title": "Ёлка changed", "key": "DEV-1", "user": "Ann", "unread": true});
        for yes in ["", "ёлка", "dev-1", "ANN changed", "unread", " Unread "] {
            assert!(fits(yes, &row), "{yes}");
        }
        for no in ["read", "\u{1F680}", "DEV-12"] {
            assert!(!fits(no, &row), "{no}");
        }
    }

    #[test]
    fn odd_rows_are_drawn() {
        let screen = json!({"kind": "notices", "panel": true, "rows": [{}, {"at": "x"}, {"at": i64::MIN}, {"at": kit::now(), "title": "Т".repeat(2000), "about": "a\n```\nb"}]});
        let page = draw(&screen, &mut View::default());
        assert_eq!(array(&page.root["children"]).len(), 2);
    }
}
