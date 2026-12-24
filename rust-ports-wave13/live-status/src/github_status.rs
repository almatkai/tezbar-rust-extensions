//! GitHub Status: one screen with the overall state, incidents, maintenance and components.
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const SUMMARY: &str = "https://www.githubstatus.com/api/v2/summary.json";
const PAGE: &str = "https://www.githubstatus.com";

fn colour(status: &str) -> &'static str {
    match status {
        "operational" => "green",
        "degraded_performance" | "partial_outage" => "yellow",
        "major_outage" => "red",
        _ => "blue",
    }
}

fn readable(status: &str) -> String {
    status.replace('_', " ")
}

fn local(raw: &str, format: &str) -> String {
    DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&Local).format(format).to_string())
        .unwrap_or_else(|_| "time unknown".into())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn markdown(data: &Value) -> String {
    let mut out = format!("# {}\n", ui::escape_markdown(ui::text(&data["status"], "description")));
    let incidents = list(&data["incidents"]);
    if incidents.is_empty() {
        out.push_str("\nNo open incidents.\n");
    }
    for incident in incidents.iter().take(20) {
        out.push_str(&format!(
            "\n## {}\n\n{} since {}\n",
            ui::escape_markdown(ui::text(incident, "name")),
            ui::escape_markdown(&readable(ui::text(incident, "status"))),
            local(ui::text(incident, "created_at"), "%b %-d, %H:%M"),
        ));
        for update in list(&incident["incident_updates"]).iter().take(20) {
            out.push_str(&format!(
                "\n- **{}** {}",
                local(ui::text(update, "updated_at"), "%b %-d, %H:%M"),
                ui::escape_markdown(&ui::clean_line(ui::text(update, "body"), 2000)),
            ));
        }
        out.push('\n');
    }
    out
}

fn tags(title: &str, components: &[Value]) -> Value {
    let mut sorted: Vec<&Value> = components
        .iter()
        // The feed lists its own "visit this page" link as a component.
        .filter(|c| !ui::text(c, "name").starts_with("Visit "))
        .collect();
    sorted.sort_by_key(|c| c["position"].as_i64().unwrap_or(i64::MAX));
    let children = sorted
        .iter()
        .map(|c| {
            let (name, status) = (ui::text(c, "name"), ui::text(c, "status"));
            let text = match status {
                "operational" => name.to_owned(),
                _ => format!("{name}: {}", readable(status)),
            };
            ui::node(
                "Detail.Metadata.TagList.Item",
                json!({"text": text, "color": colour(status)}),
                vec![],
            )
        })
        .collect();
    ui::node("Detail.Metadata.TagList", json!({"title": title}), children)
}

fn metadata(data: &Value) -> Value {
    let mut rows = vec![tags("Services", list(&data["components"]))];
    for item in list(&data["scheduled_maintenances"]).iter().take(20) {
        rows.push(ui::node("Detail.Metadata.Separator", json!({}), vec![]));
        let name = ui::text(item, "name");
        rows.push(match web::safe_link(ui::text(item, "shortlink")) {
            Some(link) => ui::node(
                "Detail.Metadata.Link",
                json!({"title": "Planned maintenance", "text": name, "target": link}),
                vec![],
            ),
            None => ui::node(
                "Detail.Metadata.Label",
                json!({"title": "Planned maintenance", "text": name}),
                vec![],
            ),
        });
        let window = format!(
            "{} to {}",
            local(ui::text(item, "scheduled_for"), "%b %-d, %H:%M"),
            local(ui::text(item, "scheduled_until"), "%H:%M"),
        );
        rows.push(ui::node(
            "Detail.Metadata.Label",
            json!({"title": "When", "text": window}),
            vec![],
        ));
        if !list(&item["components"]).is_empty() {
            rows.push(tags("Affects", list(&item["components"])));
        }
    }
    ui::node("Detail.Metadata", json!({}), rows)
}

async fn show(state: &mut Value) -> Value {
    let result = web::Request::get(SUMMARY).json().await;
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Status Page", "open", PAGE),
        view.action("Refresh", "refresh", Value::Null),
    ];
    let root = match result {
        Ok(data) if data["status"]["description"].is_string() => {
            let mut root = ui::node(
                "Detail",
                json!({"markdown": markdown(&data), "actionIds": actions}),
                vec![],
            );
            root["metadata"] = metadata(&data);
            root
        }
        other => {
            let reason = other.err().unwrap_or_else(|| "The status feed has changed".into());
            let markdown = format!("# Could not load GitHub's status\n\n{reason}\n\nPress Refresh to try again.");
            ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![])
        }
    };
    let mut reply = view.finish(state, "GitHub Status", root);
    reply["refreshMs"] = Value::Null;
    reply
}

pub async fn handle(
    ctx: &ExtensionContext,
    _command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    match op {
        "extension:run-command" => Ok(show(state).await),
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) if verb == "open" => {
                ui::open_url(ctx, data.as_str().unwrap_or_default()).await
            }
            _ => Ok(show(state).await),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degraded_services_are_named_and_the_link_row_is_dropped() {
        let row = tags(
            "Services",
            &[
                json!({"name": "Visit example for more", "status": "operational", "position": 1}),
                json!({"name": "Pages", "status": "partial_outage", "position": 3}),
                json!({"name": "Actions", "status": "operational", "position": 2}),
            ],
        );
        let names: Vec<_> = list(&row["children"])
            .iter()
            .map(|c| (ui::text(&c["props"], "text"), ui::text(&c["props"], "color")))
            .collect();
        assert_eq!(names, [("Actions", "green"), ("Pages: partial outage", "yellow")]);
    }

    #[test]
    fn missing_fields_do_not_panic() {
        assert!(markdown(&json!({"status": {}, "incidents": [{}]})).contains("time unknown"));
        metadata(&json!({"scheduled_maintenances": [{}]}));
    }
}
