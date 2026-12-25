//! Incidents: all that are open, the resolved ones page by page, and the timeline of one.
use super::{api::{self, Api}, channels, regions, COMMON};
use crate::kit::{self, array, text, After, Fact, Fault, Page, Row, View};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const FILTERS: [(&str, &str); 4] = [("all", "All Incidents"), ("ongoing", "Ongoing"), ("acknowledged", "Acknowledged"), ("resolved", "Resolved")];
/// Better Stack gives at most fifty incidents a page.
const PAGE: &str = "50";
const EVENTS: usize = 30;

fn slim(item: &Value) -> Value {
    let names: Vec<&str> = COMMON.into_iter().chain([
        "name", "url", "http_method", "cause", "started_at", "acknowledged_at", "acknowledged_by", "resolved_at", "resolved_by", "regions", "response_url", "screenshot_url", "origin_url",
    ]).collect();
    api::slim(item, &names)
}

/// The open ones and the resolved ones are asked for separately: there are few of the first, and
/// the others go back for years.
pub async fn load(api: &Api, team: &str, screen: &mut Value) -> Result<(), Fault> {
    let page = if screen["appending"] == true { screen["next_page"].as_u64().unwrap_or(1) } else { 1 };
    let resolved = [("resolved", "true"), ("per_page", PAGE)];
    let (items, more) = if screen["appending"] == true {
        api.page(api::INCIDENTS, team, &resolved, page).await?
    } else {
        let (open, resolved) = tokio::join!(api.all(api::INCIDENTS, team, &[("resolved", "false")], PAGE), api.page(api::INCIDENTS, team, &resolved, 1));
        screen["open"] = open?.iter().map(slim).collect();
        screen["rows"] = json!([]);
        resolved?
    };
    let mut rows = array(&screen["rows"]).to_vec();
    for item in items.iter().map(slim) {
        // A new incident moves the others to the next page.
        if !rows.iter().any(|known| known["id"] == item["id"]) {
            rows.push(item);
        }
    }
    screen["rows"] = json!(rows);
    screen["next_page"] = if more { json!(page + 1) } else { Value::Null };
    screen["more"] = json!(has_more(screen));
    Ok(())
}

/// Whether scrolling should load more resolved incidents.
pub fn has_more(screen: &Value) -> bool {
    screen["next_page"].is_u64() && matches!(text(screen, "filter"), "all" | "resolved")
}

pub async fn load_timeline(api: &Api, screen: &mut Value) -> Result<(), Fault> {
    let path = format!("{}/{}/timeline", api::INCIDENTS, sdk::encode_component(text(screen, "id")));
    let answer = api.get(&path, text(screen, "own_team"), &[]).await?;
    screen["markdown"] = json!(timeline(array(&answer["data"])));
    Ok(())
}

fn name(item: &Value) -> String {
    let name = [text(item, "name"), text(item, "cause")].into_iter().find(|name| !name.is_empty());
    name.map_or_else(|| format!("Incident {}", text(item, "id")), |name| ui::clean_line(name, 300))
}

fn time(raw: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.as_str()?).ok().map(|time| time.to_utc())
}

fn is_resolved(item: &Value) -> bool {
    text(item, "status") == "Resolved" || !text(item, "resolved_at").is_empty()
}

fn fits(item: &Value, filter: &str) -> bool {
    match filter {
        "ongoing" => !is_resolved(item) && text(item, "status") != "Acknowledged",
        "acknowledged" => !is_resolved(item) && text(item, "status") == "Acknowledged",
        "resolved" => is_resolved(item),
        _ => true,
    }
}

/// Better Stack reopens an incident within a day.
fn can_reopen(item: &Value, now: DateTime<Utc>) -> bool {
    is_resolved(item) && time(&item["resolved_at"]).is_some_and(|resolved| now.signed_duration_since(resolved).num_hours() < 24)
}

fn lasted(item: &Value, now: DateTime<Utc>) -> String {
    let Some(start) = time(&item["started_at"]) else { return String::new() };
    let minutes = time(&item["resolved_at"]).unwrap_or(now).signed_duration_since(start).num_minutes().max(0);
    match minutes {
        ..60 => format!("{minutes}m"),
        60..1440 => format!("{}h {}m", minutes / 60, minutes % 60),
        _ => format!("{}d {}h", minutes / 1440, minutes / 60 % 24),
    }
}

/// The last events, the oldest first.
fn timeline(items: &[Value]) -> String {
    let mut events: Vec<&Value> = items.iter().map(|item| &item["attributes"]).filter(|event| event.is_object() && text(event, "item_type") != "timeline_truncated").collect();
    events.sort_by_key(|event| time(&event["at"]));
    if events.is_empty() {
        return "Nothing on the timeline yet.".into();
    }
    let mut parts = vec![];
    if events.len() > EVENTS || events.len() < items.len() {
        parts.push("_Earlier events are in Better Stack._".to_owned());
    }
    for event in events.iter().skip(events.len().saturating_sub(EVENTS)) {
        let (data, kind) = (&event["data"], text(event, "item_type"));
        let content = &data["content"];
        let said = content.as_str().unwrap_or(text(content, "text"));
        let mut short: String = said.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(281).collect();
        if short.chars().count() > 280 {
            short.pop();
            short.push('…');
        }
        let author = text(&content["user"], "name");
        let title = match (text(data, "title").trim(), kind) {
            ("", "comment") if !author.is_empty() => format!("{author} commented"),
            ("", "comment") => "Comment".into(),
            ("", "payload") => "Payload received".into(),
            ("", "response_item") => "Response".into(),
            ("", "ai_sre") => "AI SRE".into(),
            ("", "status_report_card") => "Status report".into(),
            ("", _) if short.is_empty() => "Update".into(),
            (title, _) => title.to_owned(),
        };
        let mut part = kit::moment(text(event, "at"), kit::MINUTE);
        if !title.is_empty() {
            part.push_str(&format!(" **{}**", ui::escape_markdown(&ui::clean_line(&title, 300))));
        }
        if !short.is_empty() {
            part.push_str(&format!("\n\n> {}", ui::escape_markdown(&short)));
        }
        parts.push(part);
    }
    parts.join("\n\n")
}

fn look(status: &str) -> (&'static str, &'static str) {
    match status {
        "Started" => ("exclamationmark", "red"),
        "Acknowledged" => ("eye", "orange"),
        "Resolved" => ("check-circle", "green"),
        "Validating" => ("clock", "yellow"),
        _ => ("question", "secondary-text"),
    }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let filter = text(screen, "filter");
    let (open, resolved) = (array(&screen["open"]), array(&screen["rows"]));
    let show_team = api::several_teams(&open.iter().chain(resolved).cloned().collect());
    let all = open.iter().map(|item| ("Unresolved", item)).chain(resolved.iter().map(|item| ("Resolved", item))).filter(|(_, item)| fits(item, filter));
    let (found, hidden) = kit::window(screen, all, |(_, item)| format!("{} {} {} {} {}", name(item), text(item, "cause"), text(item, "url"), text(item, "status"), text(item, "id")));
    let mut rows = vec![];
    for (section, item) in found {
        let (icon, color) = look(text(item, "status"));
        let mut row = Row { id: text(item, "id"), title: &name(item), icon: kit::icon(icon, color), actions: actions(item, view), ..Row::default() }.build();
        kit::aside(&mut row, "", facts(item, show_team));
        rows.push((section.to_owned(), row));
    }
    let empty = rows.is_empty();
    let mut children = kit::sections(rows);
    if empty {
        let ids = [view.action("Add Incident", "push", json!({"kind": "add-incident"})), kit::refresh(view)];
        let named = FILTERS.iter().find(|(id, _)| *id == filter && filter != "all").map(|(_, title)| title);
        children.push(match named {
            Some(title) => kit::nothing(screen, &format!("No {title} Incidents"), "Try another status.", &ids),
            None => kit::nothing(screen, "No Incidents", "Press Enter to report one.", &ids),
        });
    }
    children.push(view.dropdown("Filter by Status", filter, "filter", FILTERS.into_iter()));
    let mut root = kit::searchable(screen, "Search incidents by name, cause or URL", hidden, children);
    root["props"]["isShowingDetail"] = json!(!empty);
    Page::new("Incidents", root)
}

fn actions(item: &Value, view: &mut View) -> Vec<String> {
    let id = text(item, "id");
    let data = |verb: &str| json!({"verb": verb, "id": id, "name": name(item), "team_id": kit::id(&item["team_id"])});
    let mut ids = vec![];
    kit::link(view, &mut ids, "Open in Better Stack", &api::dashboard("incidents", item));
    ids.push(view.action("Show Timeline", "push", json!({"kind": "timeline", "id": id, "name": name(item), "own_team": kit::id(&item["team_id"])})));
    kit::link(view, &mut ids, "Open URL in Browser", text(item, "url"));
    ids.push(kit::copy(view, "Copy Incident ID", id, "Copied Incident ID"));
    let screenshot = text(item, "screenshot_url");
    if !screenshot.is_empty() {
        kit::link(view, &mut ids, "Open Screenshot in Browser", screenshot);
        ids.push(kit::copy(view, "Copy Screenshot URL", screenshot, "Copied Screenshot URL"));
    }
    kit::link(view, &mut ids, "View Response Body", text(item, "response_url"));
    if !is_resolved(item) {
        if text(item, "status") != "Acknowledged" {
            ids.push(view.action("Acknowledge Incident", "incident", data("acknowledge")));
        }
        ids.push(view.action("Resolve Incident", "incident", data("resolve")));
    } else if can_reopen(item, Utc::now()) {
        ids.push(view.action("Reopen Incident", "incident", data("reopen")));
    }
    ids.push(view.action("Add Incident", "push", json!({"kind": "add-incident"})));
    kit::key(view, &["cmd"], "n");
    ids.push(kit::refresh(view));
    ids.push(kit::danger(view, "Delete Incident", "incident", data("delete")));
    ids
}

fn facts(item: &Value, show_team: bool) -> Vec<Fact> {
    let status = text(item, "status");
    let when = |field: &str, by: &str| match (kit::moment(text(item, field), kit::MINUTE), text(&item[by], "name")) {
        (time, "") => time,
        (time, person) => format!("{time} by {person}"),
    };
    let started = kit::moment(text(item, "started_at"), kit::MINUTE);
    vec![
        kit::tagged("Status", status, look(status).1),
        kit::fact("Cause", if text(item, "name").is_empty() { "" } else { text(item, "cause") }),
        kit::fact("Team", if show_team { text(item, "team_name") } else { "" }),
        kit::linked("URL", text(item, "url"), text(item, "url")),
        kit::fact("HTTP Method", text(item, "http_method").to_uppercase()),
        regions(item),
        Fact::Line,
        kit::fact("Started", if started.is_empty() { "Not confirmed yet".to_owned() } else { started }),
        kit::fact("Duration", lasted(item, Utc::now())),
        kit::fact("Acknowledged", when("acknowledged_at", "acknowledged_by")),
        kit::fact("Resolved", when("resolved_at", "resolved_by")),
        Fact::Line,
        channels(item),
        kit::linked("Screenshot", "View Screenshot", text(item, "screenshot_url")),
        kit::linked("Response Body", "View Response", text(item, "response_url")),
        kit::linked("Origin", "View Origin", text(item, "origin_url")),
        Fact::Line,
        kit::fact("ID", text(item, "id")),
    ]
}

pub fn draw_timeline(screen: &Value, view: &mut View) -> Page {
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(text(screen, "name")), text(screen, "markdown"));
    let mut ids = vec![kit::refresh(view)];
    kit::link(view, &mut ids, "Open in Better Stack", &api::dashboard("incidents", &json!({"id": screen["id"], "team_id": screen["own_team"]})));
    Page::new("Timeline", kit::detail(&markdown, vec![], ids))
}

/// Acknowledges, resolves, reopens or deletes an incident, with the team it belongs to.
pub async fn act(api: &Api, ctx: &ExtensionContext, data: Value) -> Result<After, Fault> {
    let (verb, name) = (text(&data, "verb"), text(&data, "name"));
    let (question, said) = match verb {
        "resolve" => (Some(("Resolve Incident?", format!("“{name}” will be marked as resolved, and everyone who was alerted is notified."), "Resolve")), "Incident Resolved"),
        "reopen" => (Some(("Reopen Incident?", format!("“{name}” will be ongoing again."), "Reopen")), "Incident Reopened"),
        "delete" => (Some(("Delete Incident?", format!("“{name}” will be deleted. This can't be undone."), "Delete Incident")), "Incident Deleted"),
        _ => (None, "Incident Acknowledged"),
    };
    if let Some((title, message, button)) = question {
        if !kit::confirm(ctx, title, &message, button).await? {
            return Ok(After::Stay);
        }
    }
    let path = format!("{}/{}", api::INCIDENTS, sdk::encode_component(text(&data, "id")));
    let (method, path) = if verb == "delete" { (Method::DELETE, path) } else { (Method::POST, format!("{path}/{verb}")) };
    api.change(method, &path, text(&data, "team_id"), None).await?;
    kit::changed(said, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_decide_what_is_possible() {
        let now = Utc::now();
        let ago = |hours: i64| (now - chrono::TimeDelta::hours(hours)).to_rfc3339();
        let open = json!({"status": "Started", "started_at": ago(30)});
        let done = json!({"status": "Resolved", "started_at": ago(5), "resolved_at": ago(4)});
        assert!(fits(&open, "ongoing") && !fits(&open, "resolved") && !fits(&open, "acknowledged") && fits(&open, "all"));
        assert!(fits(&json!({"status": "Acknowledged"}), "acknowledged") && !fits(&done, "ongoing"));
        assert!(can_reopen(&done, now) && !can_reopen(&open, now) && !can_reopen(&json!({"status": "Resolved", "resolved_at": ago(25)}), now));
        assert_eq!((lasted(&open, now), lasted(&done, now), lasted(&json!({}), now)), ("1d 6h".into(), "1h 0m".into(), String::new()));
        assert_eq!((name(&json!({"id": "3", "name": ""})), name(&json!({"cause": "Сбой"}))), ("Incident 3".into(), "Сбой".into()));
    }

    #[test]
    fn a_timeline_is_readable() {
        let event = |at: &str, kind: &str, data: Value| json!({"attributes": {"at": at, "item_type": kind, "data": data}});
        let shown = timeline(&[
            event("2026-01-02T00:00:00Z", "comment", json!({"content": {"text": "Смотрю\n*сейчас*", "user": {"name": "Ana"}}})),
            event("2026-01-01T00:00:00Z", "state", json!({"title": "Started 😀"})),
            event("2026-01-03T00:00:00Z", "other", Value::Null),
            event("x", "timeline_truncated", Value::Null),
        ]);
        let places = ["Earlier events", "Started 😀", "Ana commented", "Смотрю", "Update"].map(|part| shown.find(part).unwrap());
        assert!(places.is_sorted() && !shown.contains("*сейчас*"), "{shown}");
        assert_eq!(timeline(&[]), "Nothing on the timeline yet.");
        let long = timeline(&vec![event("2026-01-01T00:00:00Z", "x", json!({"content": "я".repeat(9000)})); 50]);
        assert!(long.starts_with("_Earlier") && long.matches("> ").count() == EVENTS && long.contains('…') && long.chars().count() < 10_000);
    }
}
