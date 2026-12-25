//! Confluence and Jira on a company's own servers: searches, boards, worklogs and notifications.
//!
//! Every list can show a panel with the facts that do not fit into a row.
mod api;
mod confluence;
mod jira;
mod notices;
mod query;
mod worklog;

use crate::kit::{self, array, text, After, App, Choice, Fault, Page, View};
use chrono::{DateTime, Local, TimeZone};
use query::Filter;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Atlassian;

/// How many results a server is asked for at once.
fn page_size(payload: &Value) -> u64 {
    kit::pref(payload, "paginationSize").parse().ok().filter(|n| *n > 0).unwrap_or(20).min(200)
}

/// A time of either server: milliseconds, or text such as `2026-11-10T23:30:33.000+0800`.
fn when(raw: &Value) -> Option<DateTime<Local>> {
    match raw {
        Value::Number(n) => Local.timestamp_millis_opt(n.as_i64()?).single(),
        Value::String(s) => DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%#z").ok().map(|t| t.with_timezone(&Local)),
        _ => None,
    }
}

fn stamp(raw: &Value) -> String {
    when(raw).map_or_else(String::new, |t| t.format("%b %-d, %Y %H:%M").to_string())
}

/// `3 days ago`
fn age(raw: &Value) -> Value {
    kit::note(when(raw).map_or_else(String::new, |t| kit::ago(t.timestamp_millis(), kit::now())))
}

/// `Results (20/57)`
fn heading(title: &str, screen: &Value) -> String {
    let shown = array(&screen["rows"]).len() as u64;
    format!("{title} ({shown}/{})", screen["total"].as_u64().unwrap_or_default().max(shown))
}

/// Puts the facts of a row beside the list, if the user opened the panel.
fn panel(screen: &Value, row: &mut Value, title: &str, facts: &[(&str, String)]) {
    if screen["panel"] == true {
        kit::aside(row, &format!("### {}", ui::escape_markdown(&ui::clean_line(title, 500))), facts);
    }
}

fn panel_action(view: &mut View, screen: &Value) -> String {
    let id = view.action(if screen["panel"] == true { "Hide Details" } else { "Show Details" }, "panel", Value::Null);
    kit::key(view, "i");
    id
}

/// The dropdown of a search. The choice is kept for the next time.
fn filters(view: &mut View, screen: &Value, filters: &[Filter]) -> Value {
    let options: Vec<(&str, &str)> = filters.iter().map(|f| (f.value, f.title)).collect();
    let keep = format!("filter-{}", text(screen, "kind"));
    let selected = query::chosen(filters, text(screen, "filter")).value;
    Choice { tooltip: "Filter", key: "filter", selected, reload: true, keep: Some(&keep) }.build(view, &kit::options(&options))
}

/// The chosen filter, at first the one of the last time.
async fn filter<'a>(ctx: &ExtensionContext, screen: &mut Value, filters: &'a [Filter]) -> &'a Filter {
    if screen["filter"].is_null() {
        let kept = kit::remembered(ctx, &format!("filter-{}", text(screen, "kind"))).await;
        screen["filter"] = json!(kept.unwrap_or_else(|| query::ALL.into()));
    }
    query::chosen(filters, text(screen, "filter"))
}

/// Somebody who is still typing starts the next search within this time.
async fn pause(screen: &Value, asked: &str) {
    if screen["asked"].is_string() && screen["asked"] != asked {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// Copies a query; `me` is the user name to put in the place of `currentUser()`.
async fn copy_query(ctx: &ExtensionContext, query: &str, me: Option<String>) -> Result<After, Fault> {
    let query = me.map_or_else(|| query.to_owned(), |me| query::replace_me(query, &me));
    ui::checked(sdk::copy(ctx, &query).await?, "Tezbar could not write to the clipboard")?;
    Ok(After::Said("Query Copied".into(), String::new()))
}

/// Whether a copied query should carry the user name.
fn wants_name(payload: &Value, query: &str) -> bool {
    payload["preferences"]["replaceCurrentUser"] != false && query::names_me(query)
}

impl App for Atlassian {
    fn home(&self, payload: &Value) -> Value {
        match text(payload, "command") {
            "confluence-search-content" => json!({"kind": "contents", "server": true}),
            "confluence-search-user" => json!({"kind": "people", "server": true}),
            "confluence-search-space" => json!({"kind": "spaces", "server": true}),
            "jira-board-view" => json!({"kind": "board", "local": true}),
            "jira-worklog-view" => json!({"kind": "worklogs", "local": true}),
            "jira-notification-view" => json!({"kind": "notices", "local": true}),
            "jira-manage-field" => json!({"kind": "fields", "local": true}),
            _ => json!({"kind": "issues", "server": true}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "contents" | "people" | "spaces" => confluence::load(ctx, payload, screen).await,
            "board" => jira::load_board(ctx, payload, screen).await,
            "transition" => jira::load_transition(payload, screen).await,
            "fields" => jira::load_fields(ctx, payload, screen).await,
            "worklogs" => worklog::load_list(ctx, payload, screen).await,
            "worklog" => worklog::load_form(payload, screen).await,
            "notices" => notices::load(ctx, payload, screen).await,
            _ => jira::load_issues(ctx, payload, screen).await,
        }
    }

    async fn more(&self, ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        let start = screen["next"].as_u64().unwrap_or_default();
        match text(screen, "kind") {
            "contents" | "people" | "spaces" => confluence::fetch(payload, screen, start).await,
            "issues" => jira::fetch_issues(ctx, payload, screen, start).await,
            "board" => jira::fetch_board(ctx, payload, screen, start).await,
            "notices" => notices::fetch(payload, screen, start).await.map_err(Fault::from),
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "contents" | "people" | "spaces" => confluence::draw(screen, view),
            "board" => jira::draw_board(screen, view),
            "transition" => jira::draw_transition(screen, view),
            "fields" => jira::draw_fields(screen, view),
            "worklogs" => worklog::draw_list(screen, view),
            "worklog" => worklog::draw_form(screen, view),
            "notices" => notices::draw(screen, view),
            _ => jira::draw_issues(screen, view),
        }
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        match text(screen, "kind") {
            "contents" => Some(filters(view, screen, &query::CONTENTS)),
            "spaces" => Some(filters(view, screen, &query::SPACES)),
            "issues" => Some(filters(view, screen, &query::ISSUES)),
            "board" => jira::boards(screen, view),
            "worklogs" => Some(worklog::ranges(screen, view)),
            _ => None,
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "panel" => {
                screen["panel"] = json!(screen["panel"] != true);
                Ok(After::Redraw)
            }
            "star" => confluence::star(payload, screen, &data).await,
            "copy-cql" => {
                let query = text(screen, "asked");
                let me = if wants_name(payload, query) { confluence::me(payload).await } else { None };
                copy_query(ctx, query, me).await
            }
            "copy-jql" => {
                let query = jira::shared_query(screen);
                let me = if wants_name(payload, &query) { jira::me(payload, "name").await } else { None };
                copy_query(ctx, &query, me).await
            }
            "transition" => jira::transition(payload, screen).await,
            "toggle-field" => jira::toggle_field(ctx, screen, &data).await,
            "log-work" => worklog::submit(payload, screen).await,
            "notices" => notices::enter(payload, screen).await,
            "open-notice" | "read" | "unread" | "read-all" => notices::act(ctx, verb, &data, payload).await,
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Atlassian, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_both_servers_are_understood() {
        let expected = Local.timestamp_millis_opt(1_762_788_633_000).single();
        assert_eq!(when(&json!("2025-11-10T23:30:33.000+08:00")), expected);
        assert_eq!(when(&json!("2025-11-10T23:30:33.000+0800")), expected);
        assert_eq!(when(&json!(1_762_788_633_000_i64)), expected);
        for bad in [json!(null), json!(""), json!("вчера"), json!(i64::MAX), json!({})] {
            assert_eq!(when(&bad), None);
            assert_eq!(stamp(&bad), "");
        }
    }

    #[test]
    fn page_sizes_have_limits() {
        let size = |raw: &str| page_size(&json!({"preferences": {"paginationSize": raw}}));
        assert_eq!([size("20"), size("0"), size("-3"), size("много"), size(""), size("5000")], [20, 20, 20, 20, 20, 200]);
    }

    #[test]
    fn a_heading_never_counts_less_than_it_shows() {
        assert_eq!(heading("Results", &json!({"rows": [1, 2], "total": 9})), "Results (2/9)");
        assert_eq!(heading("Results", &json!({"rows": [1, 2]})), "Results (2/2)");
    }
}
