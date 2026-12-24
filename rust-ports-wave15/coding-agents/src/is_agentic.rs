//! Is Agentic: shows the completed report of a website from is-agentic.com, and a local history.
use crate::kit::{self, Panel, Place};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web,
};
use url::Url;

const SITE: &str = "https://is-agentic.com";
const HISTORY: usize = 25;
const MAX_ISSUES: usize = 100;
const TIERS: [(&str, &str); 3] = [("essential", "Essential"), ("recommended", "Recommended"), ("bonus", "Bonus")];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let from_history = command == "view-history";
    match op {
        "extension:run-command" if from_history => history(ctx, state).await,
        "extension:run-command" => {
            let typed = match kit::argument(payload, "url") {
                text if text.is_empty() => ui::text(payload, "searchText").to_owned(),
                text => text,
            };
            state["typed"] = json!(typed);
            check(ctx, state, &typed, false).await
        }
        "extension:search-text-changed" if !from_history && !screen(state, "detail") => {
            let typed = ui::text(payload, "searchText").to_owned();
            if typed == ui::text(state, "typed") {
                return Ok(sdk::unchanged());
            }
            state["typed"] = json!(typed);
            // A newer text cancels this one, so a pause in typing sends one request.
            tokio::time::sleep(Duration::from_millis(280)).await;
            check(ctx, state, &typed, false).await
        }
        "extension:invoke-action" => act(ctx, payload, state, from_history).await,
        _ => Ok(sdk::unchanged()),
    }
}

fn screen(state: &Value, name: &str) -> bool {
    state["screen"] == name
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, from_history: bool) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = kit::common(ctx, &verb, &data).await {
        return done;
    }
    let typed = ui::text(state, "typed").to_owned();
    match verb.as_str() {
        "report" => Ok(detail(state)),
        "issue" => Ok(issue_view(state, &data)),
        "copy-json" => {
            let text = serde_json::to_string_pretty(&state["report"]).unwrap_or_default();
            ui::copy_text(ctx, &text, "Report JSON copied").await
        }
        "copy-summary" => ui::copy_text(ctx, &summary(&state["report"]), "Summary copied").await,
        "copy-issue" => {
            let text = ui::text(&issue(state, &data["id"]), ui::text(&data, "part")).to_owned();
            if text.is_empty() {
                return Err("The report has no text for this".into());
            }
            ui::copy_text(ctx, &text, "Copied").await
        }
        "look" => {
            let target = data.as_str().unwrap_or_default().to_owned();
            state["typed"] = json!(target);
            check(ctx, state, &target, true).await
        }
        "refresh" => check(ctx, state, &typed, from_history).await,
        "back" if screen(state, "detail") => {
            if state["report"].is_object() {
                return Ok(report_list(state, from_history));
            }
            home(ctx, state, from_history).await
        }
        "remove" => {
            let shown = ui::text(&data, "shown");
            if !kit::confirm(ctx, "Remove this report from the history?", &format!("{shown} leaves the list on this computer. The report itself stays online."), "Remove").await? {
                return Ok(sdk::unchanged());
            }
            let target = data["target"].clone();
            forget(ctx, move |entry| entry["target"] == target).await?;
            Ok(kit::with_notice(history(ctx, state).await?, "Removed", true))
        }
        "clear" => {
            if !kit::confirm(ctx, "Clear the report history?", "The list on this computer becomes empty. The reports themselves stay online.", "Clear History").await? {
                return Ok(sdk::unchanged());
            }
            forget(ctx, |_| true).await?;
            Ok(kit::with_notice(history(ctx, state).await?, "History cleared", true))
        }
        _ => home(ctx, state, from_history).await,
    }
}

async fn home(ctx: &ExtensionContext, state: &mut Value, from_history: bool) -> CoreResult {
    if from_history {
        return history(ctx, state).await;
    }
    let typed = ui::text(state, "typed").to_owned();
    check(ctx, state, &typed, false).await
}

/// What the user typed as a public web address.
fn normalize(text: &str) -> Result<Option<String>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let lower = text.to_lowercase();
    let full = match lower.starts_with("https://") || lower.starts_with("http://") {
        true => text.to_owned(),
        false if text.contains("://") => return Err("Only http and https addresses can be checked.".into()),
        false => format!("https://{text}"),
    };
    let url = Url::parse(&full).map_err(|_| "This is not a web address yet. Type one such as example.com.")?;
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    // Half a host name while typing is not worth a request.
    let complete = host.rsplit_once('.').is_some_and(|(_, end)| end.len() >= 2 && end.chars().any(char::is_alphabetic));
    if !complete || web::safe_link(url.as_str()).is_none() {
        return Err("Type the full address of a public website, such as example.com.".into());
    }
    Ok(Some(url.into()))
}

struct Problem {
    text: String,
    advice: String,
    missing: bool,
}

async fn fetch(address: &str) -> Result<Value, Problem> {
    let plain = |text: String| Problem { text, advice: String::new(), missing: false };
    let query = sdk::encode_component(address);
    let request = web::Request::get(format!("{SITE}/api/v1/report?url={query}")).timeout(15).limit(1024 * 1024);
    let reply = request.send().await.map_err(plain)?;
    if reply.ok() {
        let report = reply.json().map_err(plain)?;
        return match ui::text(&report, "target").is_empty() || !report["issues"].is_array() {
            true => Err(plain("Is Agentic sent a report Tezbar could not read".into())),
            false => Ok(report),
        };
    }
    let body = reply.json().unwrap_or_default();
    let said = [ui::text(&body, "detail"), ui::text(&body, "title")].into_iter().find(|t| !t.is_empty()).map(|t| ui::clean_line(t, 400));
    let missing = body["code"] == "report_not_found";
    let advice = ui::clean_line(ui::text(&body, "resolution"), 400);
    let text = match said {
        Some(said) => said,
        None => reply.success().err().unwrap_or_default(),
    };
    Err(Problem { text, advice, missing })
}

async fn check(ctx: &ExtensionContext, state: &mut Value, typed: &str, from_history: bool) -> CoreResult {
    state["screen"] = json!("list");
    state["report"] = Value::Null;
    let address = match normalize(typed) {
        Ok(Some(address)) => address,
        Ok(None) => return Ok(blank(state, "Check a website", "Type an address to see how ready the site is for AI agents.", from_history)),
        Err(hint) => return Ok(blank(state, "Keep typing", &hint, from_history)),
    };
    match fetch(&address).await {
        Ok(report) => {
            remember(ctx, &report).await;
            state["report"] = report;
            Ok(report_list(state, from_history))
        }
        Err(problem) => {
            let mut view = View::default();
            let mut actions = vec![];
            if problem.missing {
                actions.push(view.act("Start a Scan on is-agentic.com", "open", SITE));
            }
            actions.push(view.act("Refresh", "refresh", Value::Null));
            if !problem.advice.is_empty() {
                actions.push(view.act("Copy Advice", "copy", problem.advice.as_str()));
            }
            let title = if problem.missing { "No finished report for this site" } else { "The report could not be loaded" };
            let body = [problem.text.as_str(), problem.advice.as_str()].join(" ");
            let rows = vec![ui::empty("List.EmptyView", title, body.trim(), &actions)];
            Ok(list(view, state, "Is Agentic", rows, from_history))
        }
    }
}

fn blank(state: &mut Value, title: &str, body: &str, from_history: bool) -> Value {
    list(View::default(), state, "Is Agentic", vec![ui::empty("List.EmptyView", title, body, &[])], from_history)
}

fn list(mut view: View, state: &mut Value, title: &str, rows: Vec<Value>, from_history: bool) -> Value {
    let mut props = json!({"navigationTitle": title});
    if from_history {
        props["backActionId"] = json!(view.hook("back", Value::Null));
    } else {
        props["searchBarPlaceholder"] = json!("Website address");
        props["searchText"] = state["typed"].clone();
        props["__hasServerSearch"] = json!(true);
        props["filtering"] = json!(false);
    }
    view.finish(state, title, ui::node("List", props, rows))
}

fn number(value: &Value) -> String {
    value.as_f64().map_or("0".into(), |n| kit::trimmed(n, 1))
}

fn score(report: &Value) -> String {
    report["score"].as_f64().map_or("No score".into(), |s| format!("{}/100", kit::trimmed(s, 1)))
}

fn color(report: &Value) -> &'static str {
    match report["score"].as_f64() {
        Some(s) if s >= 80.0 => "green",
        Some(s) if s >= 50.0 => "yellow",
        Some(_) => "red",
        None => "secondaryText",
    }
}

fn day(text: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(text)
        .map_or("an unknown day".into(), |t| t.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string())
}

fn count(n: usize) -> String {
    format!("{n} issue{}", if n == 1 { "" } else { "s" })
}

fn result(issue: &Value) -> (&'static str, &'static str, &'static str) {
    if issue["result"] == "partial" { ("Partial", "orange", "ExclamationMark") } else { ("Failed", "red", "XMarkCircle") }
}

/// The issues with a stable key, because the ids come from outside.
fn issues(report: &Value) -> impl Iterator<Item = (usize, &Value)> {
    kit::list(&report["issues"]).iter().enumerate().take(MAX_ISSUES)
}

fn issue(state: &Value, index: &Value) -> Value {
    let index = index.as_u64().and_then(|n| usize::try_from(n).ok());
    index.and_then(|n| state["report"]["issues"].get(n)).cloned().unwrap_or_default()
}

fn report_list(state: &mut Value, from_history: bool) -> Value {
    state["screen"] = json!("list");
    let report = state["report"].clone();
    let address = ui::text(&report, "report_url");
    let mut view = View::default();
    let open = view.act("Open Full Report", "open", address);
    let total = kit::list(&report["issues"]).len();
    let actions = vec![
        view.act("Show Details", "report", Value::Null),
        open.clone(),
        view.act("Copy Report JSON", "copy-json", Value::Null),
        view.act("Copy Report Address", "copy", address),
        view.act("Refresh", "refresh", Value::Null),
    ];
    let checks = format!("{} checks, scanned {}", number(&report["eligible_checks"]), day(ui::text(&report, "scanned_at")));
    let mut top = ui::list_item("report", &ui::clean_line(ui::text(&report, "display_target"), 200), &checks, Some(&count(total)), actions);
    top["props"]["icon"] = json!({"source": "Gauge", "tintColor": color(&report)});
    let label = ui::clean_line(ui::text(&report, "score_label"), 100);
    let mut rows = vec![ui::section(&[score(&report), label].join(" · "), vec![top])];
    for (tier, title) in TIERS {
        let mut group = vec![];
        for (index, issue) in issues(&report).filter(|(_, issue)| issue["tier"] == tier) {
            let (word, tint, icon) = result(issue);
            let actions = vec![
                view.act("Show Evidence and Advice", "issue", index),
                view.act("Copy Advice", "copy-issue", json!({"id": index, "part": "recommendation"})),
                open.clone(),
            ];
            let details = ui::clean_line(ui::text(issue, "details"), 240);
            let mut row = ui::list_item(&format!("issue-{index}"), &ui::clean_line(ui::text(issue, "name"), 200), &details, None, actions);
            row["props"]["icon"] = json!({"source": icon, "tintColor": tint});
            row["props"]["accessories"] = json!([{"tag": {"value": word, "color": tint}}]);
            group.push(row);
        }
        if !group.is_empty() {
            rows.push(ui::section(&format!("{title} · {}", group.len()), group));
        }
    }
    let title = format!("{} · {}", ui::clean_line(ui::text(&report, "display_target"), 100), score(&report));
    list(view, state, &title, rows, from_history)
}

fn bucket(value: &Value) -> String {
    let n = |key: &str| number(&value[key]);
    format!("{} of {} points, {} of {} checks pass", n("earned"), n("available"), n("passing"), n("total"))
}

fn bonus(value: &Value) -> String {
    format!("{} points from {} signals", number(&value["points"]), number(&value["positive_signals"]))
}

fn summary(report: &Value) -> String {
    let parts = &report["score_breakdown"];
    let mut lines = vec![
        format!("{}: {} ({})", ui::text(report, "display_target"), score(report), ui::text(report, "score_label")),
        format!("Scanned {}", day(ui::text(report, "scanned_at"))),
        format!("Essential: {}", bucket(&parts["essential"])),
        format!("Recommended: {}", bucket(&parts["recommended"])),
        format!("Bonus: {}", bonus(&parts["bonus"])),
    ];
    for (_, issue) in issues(report) {
        lines.push(format!("- {}: {}", result(issue).0, ui::clean_line(ui::text(issue, "name"), 200)));
    }
    lines.push(ui::text(report, "report_url").to_owned());
    lines.join("\n")
}

fn detail(state: &mut Value) -> Value {
    state["screen"] = json!("detail");
    let report = state["report"].clone();
    let address = ui::text(&report, "report_url");
    let mut view = View::default();
    let mut actions = vec![view.act("Open Full Report", "open", address), view.act("Copy Summary", "copy-summary", Value::Null)];
    let mut markdown = format!(
        "# {}\n\n## {}\n\n{}\n",
        ui::escape_markdown(ui::text(&report, "display_target")),
        score(&report),
        ui::escape_markdown(ui::text(&report, "score_label")),
    );
    markdown.push_str(&match kit::list(&report["issues"]).len() {
        0 => "\nEvery check passes.".to_owned(),
        n => format!("\n### {}\n", count(n)),
    });
    for (index, issue) in issues(&report) {
        let name = ui::clean_line(ui::text(issue, "name"), 200);
        markdown.push_str(&format!("\n- **{}:** {}", result(issue).0, ui::escape_markdown(&name)));
        if index < 30 {
            actions.push(view.act(&format!("Show {name}"), "issue", index));
        }
    }
    let place = Place::Detail;
    let parts = &report["score_breakdown"];
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    root["props"]["backActionId"] = json!(view.hook("back", Value::Null));
    root["metadata"] = place.metadata(vec![
        place.tags("Score", &[(score(&report), color(&report))]),
        place.label("Checks", &number(&report["eligible_checks"])),
        place.separator(),
        place.label("Essential", &bucket(&parts["essential"])),
        place.label("Recommended", &bucket(&parts["recommended"])),
        place.label("Bonus", &bonus(&parts["bonus"])),
        place.separator(),
        place.label("Scanned", &day(ui::text(&report, "scanned_at"))),
        place.label("Website", ui::text(&report, "target")),
    ]);
    view.finish(state, "Report", root)
}

fn issue_view(state: &mut Value, index: &Value) -> Value {
    state["screen"] = json!("detail");
    let issue = issue(state, index);
    let part = |key: &str, none: &str| match ui::text(&issue, key).trim() {
        "" => none.to_owned(),
        text => ui::escape_markdown(&kit::clip(text, 20_000)),
    };
    let markdown = format!(
        "# {}\n\n## What was found\n\n{}\n\n## What to do\n\n{}",
        ui::escape_markdown(&ui::clean_line(ui::text(&issue, "name"), 300)),
        part("details", "The report gives no evidence."),
        part("recommendation", "The report gives no advice."),
    );
    let mut view = View::default();
    let actions = vec![
        view.act("Copy Advice", "copy-issue", json!({"id": index, "part": "recommendation"})),
        view.act("Copy Evidence", "copy-issue", json!({"id": index, "part": "details"})),
    ];
    let back = view.hook("back", Value::Null);
    let (word, tint, _) = result(&issue);
    let tier = TIERS.iter().find(|(tier, _)| issue["tier"] == *tier).map_or("Other", |(_, title)| title);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = Place::Detail.metadata(vec![Place::Detail.tags("Status", &[(word.into(), tint), (tier.into(), "blue")])]);
    view.finish(state, "Issue", root)
}

async fn remember(ctx: &ExtensionContext, report: &Value) {
    let entry = json!({
        "target": report["target"], "shown": report["display_target"], "url": report["report_url"],
        "score": report["score"], "label": report["score_label"],
        "issues": kit::list(&report["issues"]).len(), "at": kit::now_ms(),
    });
    // A full disk must not hide the report itself.
    let _ = sdk::update_store(ctx, "history", move |store| {
        let mut entries: Vec<Value> = kit::list(&store["entries"]).to_vec();
        entries.retain(|old| old["target"] != entry["target"]);
        entries.insert(0, entry);
        entries.truncate(HISTORY);
        *store = json!({"entries": entries});
        Ok(())
    })
    .await;
}

async fn forget(ctx: &ExtensionContext, gone: impl Fn(&Value) -> bool + Send + 'static) -> Result<(), String> {
    let change = sdk::update_store(ctx, "history", move |store| {
        let entries: Vec<Value> = kit::list(&store["entries"]).iter().filter(|e| !gone(e)).cloned().collect();
        *store = json!({"entries": entries});
        Ok(())
    });
    change.await.map(drop).map_err(|_| "The history could not be saved".into())
}

async fn history(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("history");
    state["report"] = Value::Null;
    let store = sdk::read_store(ctx, "history").await.map_err(|_| "The history on this computer could not be read")?;
    let mut view = View::default();
    let mut rows = vec![];
    let now = kit::now_ms();
    for entry in kit::list(&store["entries"]) {
        let (target, address) = (ui::text(entry, "target"), ui::text(entry, "url"));
        let actions = vec![
            view.act("Show Report", "look", target),
            view.act("Open Full Report", "open", address),
            view.act("Copy Website Address", "copy", target),
            view.act("Copy Report Address", "copy", address),
            view.danger("Remove From History", "remove", json!({"target": target, "shown": entry["shown"]})),
            view.danger("Clear History", "clear", Value::Null),
        ];
        let mut row = ui::list_item(target, &ui::clean_line(ui::text(entry, "shown"), 200), ui::text(entry, "label"), None, actions);
        row["props"]["icon"] = json!({"source": "Gauge", "tintColor": color(entry)});
        row["props"]["accessories"] = json!([
            {"text": count(entry["issues"].as_u64().unwrap_or(0) as usize)},
            {"text": kit::ago(entry["at"].as_i64().unwrap_or(now), now)},
            {"tag": {"value": score(entry), "color": color(entry)}},
        ]);
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No reports yet", "Reports you open with Check Agent Readiness are listed here.", &[]));
    }
    let props = json!({"searchBarPlaceholder": "Search checked websites"});
    Ok(view.finish(state, "Report History", ui::node("List", props, rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_completed_and_checked() {
        let ok = |text: &str| normalize(text).unwrap().unwrap();
        assert_eq!(ok(" Example.com "), "https://example.com/");
        assert_eq!(ok("HTTP://a.dev/x?y=1"), "http://a.dev/x?y=1");
        assert_eq!(ok("пример.рф"), "https://xn--e1afmkfd.xn--p1ai/");
        assert_eq!(normalize("  "), Ok(None));
        for bad in ["exam", "example.", "example.c", "ftp://example.com", "javascript:alert(1)", "https://u:p@example.com", "👋", "127.0.0.1", "a b"] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reports_with_odd_numbers_still_read_well() {
        let report = json!({
            "display_target": "a.dev", "score": 52.5, "score_label": "Fair", "scanned_at": "broken", "report_url": "https://is-agentic.com/r/a",
            "score_breakdown": {"essential": {"earned": 10.25, "available": 40, "passing": 1, "total": 4}},
            "issues": [{"name": "Robots", "tier": "essential", "result": "partial"}],
        });
        assert_eq!((score(&report), color(&report)), ("52.5/100".into(), "yellow"));
        assert_eq!(bucket(&report["score_breakdown"]["essential"]), "10.2 of 40 points, 1 of 4 checks pass");
        assert!(summary(&report).contains("Partial: Robots") && summary(&report).contains("an unknown day"));
        assert_eq!((score(&json!({"score": null})), color(&Value::Null)), ("No score".into(), "secondaryText"));
    }
}
