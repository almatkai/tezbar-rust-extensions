//! changedetection.io: the watched pages of one instance.
use crate::{
    api::{self, segment, Api},
    kit::{self, array, id, moment, show, text, After, App, Fault, Page, Row, View},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const NAME: &str = "changedetection.io";
/// A view may be 2 MB, and Base64 adds a third.
const SCREENSHOT: usize = 1_000_000;

fn connect(preferences: &Value) -> Result<Api, Fault> {
    let base = api::address(text(preferences, "instance_url"), NAME)?;
    let key = api::key(preferences, "api_key", NAME, "API key")?;
    Ok(Api::new(NAME, base, "x-api-key", key))
}

struct Watches {
    api: Result<Api, Fault>,
}

fn time(watch: &Value, field: &str) -> f64 {
    watch[field].as_f64().unwrap_or(0.0)
}

/// A page that has never changed has nothing to look at yet.
fn is_seen(watch: &Value) -> bool {
    watch["viewed"] == true || time(watch, "last_changed") <= 0.0
}

/// The answer maps ids to watches.
fn watches(answer: &Value) -> Option<Vec<Value>> {
    let rows = answer.as_object()?.iter().map(|(id, watch)| {
        json!({
            "id": id, "url": watch["url"], "title": watch["title"].as_str().or(watch["page_title"].as_str()),
            "viewed": watch["viewed"], "last_changed": watch["last_changed"], "last_checked": watch["last_checked"],
            "error": watch["last_error"].as_str().map(|e| ui::clean_line(e, 300)),
        })
    });
    Some(rows.collect())
}

fn sort(rows: &mut [&Value], by: &str) {
    let field = if by.starts_with("changed") { "last_changed" } else { "last_checked" };
    match by.rsplit_once('_').map(|(_, order)| order) {
        Some("asc") => rows.sort_by(|a, b| time(a, field).total_cmp(&time(b, field))),
        Some("des") => rows.sort_by(|a, b| time(b, field).total_cmp(&time(a, field))),
        _ => {}
    }
}

/// Times of the stored versions, newest first.
fn versions(answer: &Value) -> Vec<u64> {
    let mut times: Vec<u64> = answer.as_object().into_iter().flatten().filter_map(|(time, _)| time.parse().ok()).collect();
    times.sort_unstable_by(|a, b| b.cmp(a));
    times
}

fn is_png(raw: &[u8]) -> bool {
    raw.starts_with(b"\x89PNG\r\n\x1a\n")
}

impl Watches {
    fn page(&self, path: &str) -> String {
        self.api.as_ref().map(|api| api.page(path)).unwrap_or_default()
    }

    fn row(&self, watch: &Value, view: &mut View) -> Value {
        let key = text(watch, "id");
        let route = segment(key);
        let url = text(watch, "url");
        let error = text(watch, "error");
        let seen = is_seen(watch);
        let mut actions = vec![
            view.action("View Details", "push", json!({"kind": "watch", "id": key, "url": url})),
            view.action("Open Preview", "open", self.page(&format!("preview/{route}#text"))),
            view.action("Open Diff", "open", self.page(&format!("diff/{route}#text"))),
            view.action("View History", "push", json!({"kind": "history", "id": key, "url": url})),
        ];
        kit::key(view, "h");
        actions.push(view.action("Edit in Browser", "open", self.page(&format!("edit/{route}#general"))));
        kit::key(view, "e");
        actions.push(view.action("Open Watched Page", "open", url));
        kit::key(view, "o");
        if time(watch, "last_changed") > 0.0 {
            actions.push(view.action(if seen { "Mark as Unseen" } else { "Mark as Seen" }, "seen", json!({"id": key, "seen": !seen})));
            kit::key(view, "m");
        }
        actions.push(view.action("Create Watch", "push", json!({"kind": "new"})));
        kit::key(view, "n");
        actions.push(kit::danger(view, "Delete Watch", "delete", json!({"id": key, "url": url})));
        actions.push(kit::refresh(view));
        let ago = |field: &str| Some(moment(time(watch, field))).filter(|t| !t.is_empty()).unwrap_or_else(|| "never".into());
        Row {
            id: key,
            title: url,
            subtitle: if error.is_empty() { text(watch, "title") } else { error },
            icon: if error.is_empty() { kit::icon("globe-01-16", if seen { "secondaryText" } else { "blue" }) } else { kit::icon("warning-16", "red") },
            accessories: vec![
                kit::tag(if error.is_empty() { "" } else { "Error" }, "red"),
                kit::note(format!("Checked {}", ago("last_checked"))),
                kit::note(format!("Changed {}", ago("last_changed"))),
            ],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn list(&self, screen: &Value, view: &mut View) -> Page {
        let words = |w: &Value| format!("{} {}", text(w, "url"), text(w, "title"));
        let by = text(screen, "sort");
        let mut sorted: Vec<&Value> = array(&screen["rows"]).iter().collect();
        sort(&mut sorted, by);
        // The unseen ones come first, in the same order.
        sorted.sort_by_key(|w| is_seen(w));
        let window = kit::window(screen, sorted, words);
        let (mut unseen, mut seen) = (vec![], vec![]);
        for watch in &window.rows {
            let row = self.row(watch, view);
            if is_seen(watch) { seen.push(row) } else { unseen.push(row) }
        }
        let options = [
            ("none", "Default Sort"),
            ("changed_des", "Last Changed (Newest First)"),
            ("changed_asc", "Last Changed (Oldest First)"),
            ("checked_des", "Last Checked (Newest First)"),
            ("checked_asc", "Last Checked (Oldest First)"),
        ];
        let accessory = kit::choice(view, "Sort", "sort", if by.is_empty() { "none" } else { by }, "sort", &options);
        let mut children = vec![];
        for (title, rows) in [("Unseen", unseen), ("Seen", seen)] {
            if !rows.is_empty() {
                children.push(kit::section(title, rows.len(), rows));
            }
        }
        if children.is_empty() {
            let ids = [view.action("Create Watch", "push", json!({"kind": "new"})), kit::refresh(view)];
            children.push(window.nothing("No Watches", "Create one to be told when a page changes.", &ids));
        }
        Page::new("Watches", window.list("Search watches", children, json!({"searchBarAccessory": accessory})))
    }

    fn details(&self, screen: &Value, view: &mut View) -> Page {
        let watch = &screen["watch"];
        let tags = &screen["tags"];
        let route = segment(text(screen, "id"));
        let names: Vec<String> = array(&watch["tags"]).iter().filter_map(Value::as_str).map(|t| {
            Some(text(&tags[t], "title")).filter(|n| !n.is_empty()).unwrap_or(t).to_owned()
        }).collect();
        let mut rows = vec![
            ("Tags", names.join(", ")),
            ("Checks", id(&watch["check_count"])),
            ("Created", moment(time(watch, "date_created"))),
            ("Last Viewed", Some(moment(time(watch, "last_viewed"))).filter(|t| !t.is_empty()).unwrap_or_else(|| "Never".into())),
            ("Method", text(watch, "method").to_owned()),
            ("Notifications Sent", id(&watch["notification_alert_count"])),
            ("Paused", show(&watch["paused"])),
            ("Looks for", if text(watch, "processor") == "restock_diff" { "Price and stock" } else { "Changed text" }.to_owned()),
            ("Sorts Lines", show(&watch["sort_text_alphabetically"])),
        ];
        if let Some(error) = watch["last_error"].as_str() {
            rows.insert(0, ("Error", error.to_owned()));
        }
        let title = Some(text(watch, "title")).filter(|t| !t.is_empty()).unwrap_or(text(screen, "url"));
        let mut markdown = format!("# {}\n\n{}\n\n", ui::escape_markdown(title), ui::escape_markdown(text(screen, "url")));
        if let Some(shot) = screen["shot"].as_str() {
            markdown.push_str(&format!("![Screenshot](data:image/png;base64,{shot})\n\n"));
        }
        markdown.push_str("## Latest Snapshot\n\n");
        match screen["snapshot"].as_str() {
            Some(snapshot) => markdown.push_str(&kit::code(snapshot, 60_000)),
            None => markdown.push_str(&ui::escape_markdown(text(screen, "missing"))),
        }
        let actions = vec![
            view.action("View History", "push", json!({"kind": "history", "id": screen["id"], "url": screen["url"]})),
            view.action("Open Preview", "open", self.page(&format!("preview/{route}#text"))),
            kit::refresh(view),
        ];
        let mut root = kit::detail("", &rows, actions);
        // Set apart, because a screenshot is longer than the usual limit and must not be cut.
        root["props"]["markdown"] = json!(markdown);
        Page::new("Watch", root)
    }

    fn history(&self, screen: &Value, view: &mut View) -> Page {
        let route = segment(text(screen, "id"));
        let all = array(&screen["rows"]);
        let window = kit::window(screen, all, |t| moment(t.as_f64().unwrap_or(0.0)));
        let rows: Vec<Value> = window.rows.iter().map(|time| {
            let key = id(time);
            let mut actions = vec![view.action("Open Snapshot", "open", self.page(&format!("preview/{route}?version={key}#text")))];
            let older = all.iter().position(|t| t == *time).and_then(|index| all.get(index + 1));
            if let Some(older) = older {
                actions.push(view.action("Open Diff", "open", self.page(&format!("diff/{route}?from_version={}&to_version={key}#text", id(older)))));
            }
            actions.push(kit::refresh(view));
            Row {
                id: &key,
                title: &moment(time.as_f64().unwrap_or(0.0)),
                subtitle: if older.is_none() { "First version" } else { "" },
                icon: kit::icon("clock-16", "primaryText"),
                actions,
                ..Row::default()
            }
            .build()
        }).collect();
        let children = if window.is_empty() {
            let ids = [kit::refresh(view)];
            vec![window.nothing("No History", "This page has not been stored yet.", &ids)]
        } else {
            vec![kit::section(text(screen, "url"), window.total, rows)]
        };
        Page::new("History", window.list("Search versions", children, json!({})))
    }
}

impl App for Watches {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let path = format!("api/v1/watch/{}", segment(text(screen, "id")));
        match text(screen, "kind") {
            "" => {
                if screen["sort"].is_null() {
                    screen["sort"] = json!(kit::remembered(ctx, "sort").await);
                }
                let answer = api.read(api.request(Method::GET, "api/v1/watch").limit(16 * 1024 * 1024)).await?;
                let rows = watches(&answer).ok_or_else(|| Fault::titled("Unexpected Answer", "This does not look like changedetection.io. Check the address in the settings."))?;
                screen["rows"] = Value::Array(rows);
            }
            "watch" => {
                let shot = format!("static/screenshot/{}", segment(text(screen, "id")));
                let (watch, tags, snapshot, shot) = tokio::join!(
                    api.get(&path),
                    api.get("api/v1/tags"),
                    api.request(Method::GET, &format!("{path}/history/latest")).send(),
                    api.request(Method::GET, &shot).limit(SCREENSHOT).send(),
                );
                screen["watch"] = watch?;
                screen["tags"] = tags.unwrap_or_default();
                (screen["snapshot"], screen["missing"]) = match snapshot {
                    Ok(reply) if reply.ok() => (json!(latest(&reply)), Value::Null),
                    Ok(reply) if reply.status == 404 => (Value::Null, json!("Nothing has been stored for this page yet.")),
                    _ => (Value::Null, json!("The snapshot could not be loaded. Refresh to try again.")),
                };
                // Only instances with a browser attached take screenshots.
                screen["shot"] = json!(shot.ok().filter(|r| r.ok() && is_png(&r.body)).map(|r| STANDARD.encode(&r.body)));
            }
            "history" => screen["rows"] = json!(versions(&api.get(&format!("{path}/history")).await?)),
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "watch" => self.details(screen, view),
            "history" => self.history(screen, view),
            "new" => {
                let check = |id: &str, title: &str, label: &str, on: bool| kit::field("Checkbox", id, title, screen, json!(on), json!({"label": label}));
                let methods = json!([["GET", "GET"], ["POST", "POST"], ["PUT", "PUT"], ["DELETE", "DELETE"]]);
                let fields = vec![
                    kit::field("TextField", "url", "URL", screen, json!("https://"), json!({"required": true, "placeholder": "https://example.com/page"})),
                    kit::field("TextField", "title", "Title", screen, json!(""), json!({"placeholder": "Optional"})),
                    check("paused", "Checks", "Paused", true),
                    check("muted", "Notifications", "Muted", false),
                    kit::field("Dropdown", "method", "Method", screen, json!("GET"), json!({"options": methods})),
                ];
                let submit = view.submit("Create Watch", "create", Value::Null);
                Page::new("Create Watch", kit::form(fields, vec![submit]))
            }
            _ => self.list(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let form = &payload["formValues"];
        let path = format!("api/v1/watch/{}", segment(text(&data, "id")));
        match verb {
            "sort" => {
                screen["sort"] = json!(text(form, "value"));
                kit::remember(ctx, "sort", &screen["sort"]).await;
                Ok(After::Redraw)
            }
            "seen" => {
                let seen = data["seen"] == true;
                let viewed = if seen { Utc::now().timestamp() } else { 0 };
                api.write(Method::PUT, &path, Some(json!({"last_viewed": viewed}))).await?;
                Ok(After::Changed(if seen { "Marked as seen" } else { "Marked as unseen" }.into(), String::new()))
            }
            "delete" => {
                let message = format!("{}\nIts history is deleted too.", text(&data, "url"));
                if !kit::confirm(ctx, "Delete this watch?", &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &path, None).await?;
                Ok(After::Changed("Watch deleted".into(), String::new()))
            }
            "create" => {
                let url = text(form, "url").trim();
                if web::safe_link(url).is_none_or(|u| !u.starts_with("http")) || url.len() < 11 {
                    return Err(kit::invalid(screen, payload, &[("url", "Enter a whole address, starting with https://".into())]));
                }
                kit::typed(screen, payload);
                let method = Some(text(form, "method")).filter(|m| !m.is_empty()).unwrap_or("GET");
                let mut body = json!({"url": url, "paused": form["paused"] == true, "notification_muted": form["muted"] == true, "method": method});
                let title = text(form, "title").trim();
                if !title.is_empty() {
                    body["title"] = json!(title);
                }
                api.write(Method::POST, "api/v1/watch", Some(body)).await?;
                Ok(After::Done("Watch created".into(), url.into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

/// The stored text. Some versions send it as a JSON string.
fn latest(reply: &web::Reply) -> String {
    match reply.json() {
        Ok(Value::String(text)) => text,
        _ => reply.text(),
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Watches { api: connect(&payload["preferences"]) }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_without_a_change_counts_as_seen() {
        assert!(is_seen(&json!({"viewed": false, "last_changed": 0})) && is_seen(&json!({})));
        assert!(!is_seen(&json!({"viewed": false, "last_changed": 5})) && is_seen(&json!({"viewed": true, "last_changed": 5})));
    }

    #[test]
    fn sorting_is_stable_and_has_a_default() {
        let rows = [json!({"id": 1, "last_changed": 5}), json!({"id": 2, "last_changed": 9}), json!({"id": 3})];
        let ids = |by: &str| {
            let mut sorted: Vec<&Value> = rows.iter().collect();
            sort(&mut sorted, by);
            sorted.iter().map(|r| number(r)).collect::<Vec<_>>()
        };
        fn number(row: &Value) -> u64 {
            row["id"].as_u64().unwrap()
        }
        assert_eq!((ids("changed_des"), ids("changed_asc")), (vec![2, 1, 3], vec![3, 1, 2]));
        assert_eq!((ids("checked_des"), ids(""), ids("none")), (vec![1, 2, 3], vec![1, 2, 3], vec![1, 2, 3]));
    }

    #[test]
    fn answers_are_read_safely() {
        let rows = watches(&json!({"a": {"url": "https://пример.рф", "last_error": false, "title": null}})).unwrap();
        assert_eq!((text(&rows[0], "id"), rows[0]["error"].is_null()), ("a", true));
        assert!(watches(&json!([])).is_none());
        assert_eq!(versions(&json!({"9": "x", "10": "y", "z": "q"})), [10, 9]);
        assert!(versions(&json!("x")).is_empty() && !is_png(b"<html>"));
    }
}
