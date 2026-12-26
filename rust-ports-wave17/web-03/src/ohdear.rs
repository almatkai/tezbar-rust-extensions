//! The monitors of the user's own Oh Dear account, the ones with problems first.
//!
//! The original signs in through Raycast. The public API of Oh Dear takes a token that every user
//! can create in the dashboard, so the port asks for one in its settings.
use crate::kit::{self, text, After, App, Fault, Row, View};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web;

const SERVICE: &str = "Oh Dear";
const PAGE: usize = 100;
/// More monitors than this are not read.
const LAST_PAGE: usize = 40;

struct OhDear;

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&OhDear, ctx, command, op, payload, state).await
}

fn setup(title: &str, message: &str) -> Fault {
    Fault::setup(title, message).link("Open Oh Dear", "https://ohdear.app/user/api-tokens")
}

async fn get(path: &str, token: &str) -> Result<Value, Fault> {
    let request = || web::Request::get(format!("https://ohdear.app/api/{path}")).bearer(token).header("Accept", "application/json");
    let reply = kit::read(request).await?;
    kit::judge(&reply, SERVICE).map_err(|fault| match fault.status {
        401 | 403 => setup("Token Not Accepted", "Oh Dear did not accept the API token. Create a new one in Oh Dear and put it into the extension settings."),
        _ => fault,
    })
}

async fn monitors(token: &str) -> Result<Vec<Value>, Fault> {
    let mut all = vec![];
    for page in 1..=LAST_PAGE {
        let answer = get(&format!("monitors?page%5Bnumber%5D={page}"), token).await?;
        let Some(rows) = answer["data"].as_array() else { return Err(kit::unreadable(SERVICE)) };
        all.extend(rows.iter().filter(|row| row["id"].is_u64()).map(monitor));
        if answer["links"]["next"].is_null() || rows.is_empty() {
            break;
        }
    }
    Ok(all)
}

/// Team names by id. The list also works without them.
async fn teams(token: &str) -> HashMap<u64, String> {
    let answer = get("me", token).await.unwrap_or_default();
    kit::array(&answer["teams"]).iter().filter_map(|team| Some((team["id"].as_u64()?, kit::show(&team["name"])))).collect()
}

/// Only what the list shows, in the order of urgency.
fn monitor(raw: &Value) -> Value {
    let mut checks: Vec<Value> = kit::array(&raw["checks"])
        .iter()
        .filter(|check| check["enabled"] == true)
        .map(|check| {
            let kind = kit::show(&check["type"]);
            let label = kit::show(&check["label"]);
            json!({
                "type": kind, "label": if label.is_empty() { &kind } else { &label }, "summary": kit::show(&check["summary"]), "rank": rank(check),
                "snoozed": check["active_snooze"].is_object() || check["active_snooze"] == true,
            })
        })
        .collect();
    checks.sort_by_key(|check| check["rank"].as_u64());
    let address = kit::show(&raw["sort_url"]);
    let label = kit::show(&raw["label"]);
    json!({
        "id": raw["id"], "team": raw["team_id"], "label": if label.is_empty() { &address } else { &label }, "address": address, "tags": raw["tags"],
        "rank": checks.first().map_or(5, |check| check["rank"].as_u64().unwrap_or(5)), "checks": checks,
    })
}

/// 0 is an outage, 2 a warning, 3 no result yet, 4 passed; 5 means that nothing is checked.
fn rank(check: &Value) -> u64 {
    match text(check, "latest_run_result") {
        "failed" if check["type"] == "uptime" => 0,
        "failed" | "errored-or-timed-out" => 1,
        "warning" => 2,
        "succeeded" => 4,
        _ => 3,
    }
}

/// The icon, its colour and a word for a rank.
fn state(rank: u64) -> (&'static str, &'static str, &'static str) {
    match rank {
        0 => ("xmark", "red", "Down"),
        1 => ("xmark", "red", "Failed"),
        2 => ("warning", "orange", "Warning"),
        3 => ("clock", "secondarytext", "Pending"),
        4 => ("checkmark", "green", "Passed"),
        _ => ("minus", "secondarytext", "No checks"),
    }
}

/// The page of a check in the dashboard.
fn report(id: &str, kind: &str) -> String {
    let path = match kind {
        "performance" => "uptime/report".into(),
        "cron" => "scheduled-tasks/list".into(),
        "application_health" => "application-health/run".into(),
        "dns" => "dns/latest".into(),
        "lighthouse" => "lighthouse/latest".into(),
        other => format!("{}/report", tezbar_extension_sdk::encode_component(&other.replace('_', "-"))),
    };
    format!("https://ohdear.app/monitors/{id}/check/{path}")
}

fn dashboard(id: &str) -> String {
    format!("https://ohdear.app/monitors/{id}/active-checks")
}

/// What stands at the end of a row: the worst problem and how many more there are.
fn status(monitor: &Value) -> String {
    let rank = monitor["rank"].as_u64().unwrap_or(5);
    let problems = kit::array(&monitor["checks"]).iter().filter(|check| check["rank"].as_u64().is_some_and(|rank| rank < 3)).count();
    if problems == 0 {
        return state(rank).2.into();
    }
    let first = &monitor["checks"][0];
    let name = if rank == 0 { "Down" } else { text(first, "label") };
    let snoozed = if first["snoozed"] == true { " (snoozed)" } else { "" };
    let more = if problems > 1 { format!(" +{}", problems - 1) } else { String::new() };
    format!("{name}{snoozed}{more}")
}

fn row(monitor: &Value, teams: &Value, view: &mut View) -> Value {
    let id = kit::show(&monitor["id"]);
    let checks = kit::array(&monitor["checks"]);
    let rank = monitor["rank"].as_u64().unwrap_or(5);
    let mut actions = vec![];
    if let Some(first) = checks.first().filter(|_| rank < 3) {
        actions.push(view.action(&format!("Open {} Report", text(first, "label")), "open", report(&id, text(first, "type"))));
    }
    actions.push(view.action("Open Monitor", "open", dashboard(&id)));
    if !checks.is_empty() {
        actions.push(view.action("Check Reports", "push", json!({"kind": "checks", "id": id, "label": monitor["label"], "checks": checks, "search": true})));
    }
    actions.push(kit::copy(view, "Copy Monitor Link", &dashboard(&id), "Copied the link"));
    actions.push(kit::refresh(view));
    let (icon, tint, _) = state(rank);
    let team = monitor["team"].as_u64().map(|team| kit::show(&teams[team.to_string()])).unwrap_or_default();
    Row { id: &id, title: text(monitor, "label"), subtitle: &team, icon: kit::icon(icon, tint), extras: vec![status(monitor)], actions, ..Row::default() }.build()
}

fn check_rows(screen: &Value, view: &mut View) -> Vec<Value> {
    let (id, query) = (text(screen, "id"), text(screen, "query"));
    let mut rows = vec![];
    for (index, check) in kit::array(&screen["checks"]).iter().enumerate() {
        let (label, summary) = (text(check, "label"), text(check, "summary"));
        if !kit::matches(query, &format!("{label} {summary}")) {
            continue;
        }
        let link = report(id, text(check, "type"));
        let actions = vec![view.action("Open Report", "open", link.as_str()), kit::copy(view, "Copy Report Link", &link, "Copied the link")];
        let (icon, tint, word) = state(check["rank"].as_u64().unwrap_or(3));
        let extras = vec![if check["snoozed"] == true { format!("{word} (snoozed)") } else { word.into() }];
        rows.push(Row { id: &index.to_string(), title: label, subtitle: summary, icon: kit::icon(icon, tint), extras, actions, ..Row::default() }.build());
    }
    rows
}

impl App for OhDear {
    fn home(&self, _command: &str, _payload: &Value) -> Value {
        json!({"kind": "monitors", "search": true, "filter": "all"})
    }

    async fn load(&self, _ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] != "monitors" {
            return Ok(());
        }
        let token = kit::setting(payload, "apiToken")
            .ok_or_else(|| setup("Add Your API Token", "Create an API token in Oh Dear under API Access and put it into the extension settings."))?;
        if !kit::printable(token) {
            return Err(setup("Check Your API Token", "The API token in the settings contains characters that a token never has."));
        }
        let (all, teams) = tokio::join!(monitors(token), teams(token));
        let mut all = all?;
        all.sort_by_cached_key(|monitor| (monitor["rank"].as_u64(), text(monitor, "label").to_lowercase()));
        screen["monitors"] = all.into();
        screen["teams"] = teams.into_iter().map(|(id, name)| (id.to_string(), json!(name))).collect::<serde_json::Map<_, _>>().into();
        Ok(())
    }

    fn menu(&self, screen: &Value, view: &mut View) -> Option<Value> {
        let options = [("all", "All Monitors"), ("issues", "Open Issues")];
        (screen["kind"] == "monitors").then(|| view.dropdown("Filter monitors", text(screen, "filter"), "filter", options.into_iter()))
    }

    fn draw(&self, screen: &Value, _payload: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "checks" {
            let mut rows = check_rows(screen, view);
            if rows.is_empty() {
                rows.push(kit::nothing(screen, "No Checks", "No check matches this search.", &[]));
            }
            return (text(screen, "label").into(), kit::collection(screen, rows, kit::props(screen, "Search checks", false)));
        }
        let query = text(screen, "query");
        let all = kit::array(&screen["monitors"]);
        let fits = |monitor: &&Value| {
            let tags: Vec<String> = kit::array(&monitor["tags"]).iter().map(kit::show).collect();
            (screen["filter"] != "issues" || monitor["rank"].as_u64().is_some_and(|rank| rank < 3))
                && kit::matches(query, &format!("{} {} {}", text(monitor, "label"), text(monitor, "address"), tags.join(" ")))
        };
        let found: Vec<&Value> = all.iter().filter(fits).collect();
        let limit = kit::shown(screen, PAGE);
        let mut rows: Vec<Value> = found.iter().take(limit).map(|monitor| row(monitor, &screen["teams"], view)).collect();
        if rows.is_empty() {
            let refresh = kit::refresh(view);
            let (title, message) = if all.is_empty() { ("No Monitors", "Add a monitor in Oh Dear first.") } else { ("No Matching Monitors", "Try another search or filter.") };
            rows.push(kit::nothing(screen, title, message, &[refresh]));
        }
        ("Oh Dear".into(), kit::collection(screen, rows, kit::props(screen, "Search by name, address or tag", found.len() > limit)))
    }

    async fn act(&self, _ctx: &ExtensionContext, verb: &str, _data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = text(&payload["formValues"], "value");
        if verb == "filter" && ["all", "issues"].contains(&chosen) {
            screen["filter"] = json!(chosen);
            screen["pages"] = json!(1);
        }
        Ok(After::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(kind: &str, result: Value) -> Value {
        json!({"type": kind, "label": kind.to_uppercase(), "enabled": true, "latest_run_result": result, "active_snooze": null})
    }

    #[test]
    fn the_worst_check_decides() {
        let site = |checks: Vec<Value>| monitor(&json!({"id": 1, "label": "A", "checks": checks}));
        let (failed, warning, passed) = (json!("failed"), json!("warning"), json!("succeeded"));
        assert_eq!(status(&site(vec![check("dns", passed.clone()), check("uptime", failed.clone()), check("cron", warning.clone())])), "Down +1");
        assert_eq!(status(&site(vec![check("dns", failed)])), "DNS");
        assert_eq!(status(&site(vec![check("dns", passed), check("cron", Value::Null)])), "Pending");
        assert_eq!(status(&site(vec![])), "No checks");
        let mut snoozed = check("dns", warning);
        snoozed["active_snooze"] = json!({"id": 1});
        assert_eq!(status(&site(vec![snoozed.clone()])), "DNS (snoozed)");
        snoozed["enabled"] = json!(false);
        assert_eq!(status(&site(vec![snoozed])), "No checks", "a disabled check does not count");
        assert_eq!(status(&monitor(&json!({"checks": "x"}))), "No checks");
    }

    #[test]
    fn reports_have_their_own_pages() {
        for (kind, path) in [("performance", "uptime/report"), ("broken_links", "broken-links/report"), ("cron", "scheduled-tasks/list"), ("dns", "dns/latest"), ("a/../b", "a%2F..%2Fb/report")] {
            assert_eq!(report("7", kind), format!("https://ohdear.app/monitors/7/check/{path}"));
        }
    }
}
