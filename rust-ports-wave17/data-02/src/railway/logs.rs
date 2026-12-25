//! Deploy, build and HTTP logs of one deployment.
use super::{api::{self, Place, Rail}, look};
use crate::kit::{self, array, text, After, Fact, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const LIMIT: usize = 500;
const TYPES: [(&str, &str, &str); 3] = [("deploy", "Deploy Logs", "--deployment"), ("build", "Build Logs", "--build"), ("http", "HTTP Logs", "--http")];

const DEPLOY: &str = "query deploymentLogs($deploymentId: String!, $limit: Int) { deployment(id: $deploymentId) { status } \
     logs: deploymentLogs(deploymentId: $deploymentId, limit: $limit) { timestamp message severity attributes { key value } } }";
const BUILD: &str = "query buildLogs($deploymentId: String!, $limit: Int) { deployment(id: $deploymentId) { status } \
     logs: buildLogs(deploymentId: $deploymentId, limit: $limit) { timestamp message severity attributes { key value } } }";
const SNAPSHOT: &str = "query buildLogs($deploymentId: String!, $environmentId: String!, $filter: String, $beforeLimit: Int, $beforeDate: String, $anchorDate: String) { \
     deployment(id: $deploymentId) { status } logs: environmentLogs(environmentId: $environmentId, filter: $filter, beforeLimit: $beforeLimit, beforeDate: $beforeDate, \
     anchorDate: $anchorDate, afterDate: $anchorDate, afterLimit: 0) { timestamp message severity attributes { key value } } }";
const HTTP: &str = "query httpLogs($deploymentId: String!, $beforeLimit: Int!) { deployment(id: $deploymentId) { status } \
     logs: httpLogs(deploymentId: $deploymentId, beforeLimit: $beforeLimit) { timestamp requestId method path host httpStatus totalDuration upstreamRqDuration srcIp clientUa edgeRegion txBytes rxBytes upstreamErrors } }";

pub fn screen(place: &Place, deployment: &Value) -> Value {
    kit::listing("logs", json!({"place": place.json(), "deployment": deployment, "type": look::log_type(text(deployment, "status")), "details": false}))
}

pub async fn load(rail: &Rail, screen: &mut Value) -> Result<(), Fault> {
    let deployment = &screen["deployment"];
    let id = &deployment["id"];
    let snapshot = text(deployment, "snapshotId");
    let data = match text(screen, "type") {
        "http" => rail.ask(HTTP, json!({"deploymentId": id, "beforeLimit": LIMIT})).await?,
        "build" if !snapshot.is_empty() => {
            let now = chrono::Utc::now();
            let iso = |time: chrono::DateTime<chrono::Utc>| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            // The first events of a build can be a little older than the deployment.
            let start = api::time(&deployment["createdAt"]).and_then(|time| time.checked_sub_signed(chrono::TimeDelta::minutes(5))).unwrap_or(now);
            let filter = format!("(@snapshot:{snapshot} OR @replica:{snapshot})");
            rail.ask(SNAPSHOT, json!({"deploymentId": id, "environmentId": deployment["environmentId"], "filter": filter, "beforeLimit": LIMIT, "beforeDate": iso(start), "anchorDate": iso(now)})).await?
        }
        "build" => rail.ask(BUILD, json!({"deploymentId": id, "limit": LIMIT})).await?,
        _ => rail.ask(DEPLOY, json!({"deploymentId": id, "limit": LIMIT})).await?,
    };
    let logs = array(&data["logs"]);
    // Railway can send one more than asked for.
    let mut rows = logs[logs.len().saturating_sub(LIMIT)..].to_vec();
    if screen["type"] != "http" {
        rows = rows.iter().map(entry).filter(|row| !text(row, "message").trim().is_empty()).collect();
    }
    let status = data["deployment"]["status"].as_str().unwrap_or_else(|| text(deployment, "status")).to_owned();
    screen["live"] = json!(look::in_progress(&status));
    screen["rows"] = json!(rows);
    Ok(())
}

fn entry(log: &Value) -> Value {
    let attributes: Vec<Value> = array(&log["attributes"]).iter().map(|one| json!([one["key"], decoded(text(one, "value"))])).collect();
    json!({"timestamp": log["timestamp"], "message": plain(text(log, "message")), "level": level(text(log, "severity"), &attributes), "attributes": attributes})
}

/// Values of attributes are plain text or JSON text.
fn decoded(raw: &str) -> String {
    serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.into())
}

/// Text without the color codes of a terminal.
fn plain(raw: &str) -> String {
    let mut parts = raw.split("\u{1b}[");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let rest = part.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ';' | '?'));
        out.push_str(rest.strip_prefix(|c: char| c.is_ascii_alphabetic()).unwrap_or(part));
    }
    out
}

fn level(severity: &str, attributes: &[Value]) -> &'static str {
    let attribute = |name: &str| attributes.iter().find(|one| one[0] == name).and_then(|one| one[1].as_str()).unwrap_or_default().to_lowercase();
    let levels = [severity.to_lowercase(), attribute("level"), attribute("severity"), attribute("lvl")];
    let any = |known: &[&str]| levels.iter().any(|level| known.contains(&level.as_str()));
    let error = attribute("error");
    if (!error.is_empty() && error != "null") || any(&["error", "err", "fatal", "critical"]) {
        "error"
    } else if any(&["warn", "warning"]) {
        "warn"
    } else {
        "info"
    }
}

fn status_color(status: u64) -> &'static str {
    match status {
        500.. => "red",
        400.. => "orange",
        300.. => "blue",
        _ => "green",
    }
}

/// Railway sends a JSON list such as `[{"error": "…"}]` as text.
fn upstream_errors(raw: &str) -> String {
    match serde_json::from_str::<Vec<Value>>(raw) {
        Ok(errors) => errors.iter().map(|one| text(one, "error")).filter(|error| !error.is_empty()).collect::<Vec<_>>().join("; "),
        Err(_) => raw.into(),
    }
}

/// All lines, the oldest first.
fn everything(screen: &Value) -> String {
    let http = screen["type"] == "http";
    let line = |row: &Value| {
        let time = text(row, "timestamp");
        if http {
            return format!("{time} {} {} {} {}ms", text(row, "method"), text(row, "path"), kit::show(&row["httpStatus"]), kit::show(&row["totalDuration"]));
        }
        format!("{time} {}", text(row, "message"))
    };
    array(&screen["rows"]).iter().map(line).collect::<Vec<_>>().join("\n")
}

pub async fn copy_all(ctx: &ExtensionContext, screen: &Value) -> Result<After, Fault> {
    ui::copy_text(ctx, &everything(screen), "Copied All Logs").await?;
    Ok(After::Said("Copied All Logs".into(), String::new()))
}

struct Look {
    title: String,
    icon: Value,
    accessories: Vec<Value>,
    copy: (&'static str, String),
    markdown: String,
    facts: Vec<Fact>,
}

fn http_look(row: &Value) -> Look {
    let (status, host, path) = (row["httpStatus"].as_u64().unwrap_or(0), text(row, "host"), text(row, "path"));
    let (color, method, id) = (status_color(status), text(row, "method"), text(row, "requestId"));
    let time = |name: &str| format!("{}ms", kit::show(&row[name]));
    let line = |title: &str, name: &str| kit::fact(title, kit::show(&row[name]));
    Look {
        title: format!("{method} {path}"),
        icon: kit::icon("circle-filled", color),
        accessories: vec![kit::tag(status.to_string(), color), kit::note(time("totalDuration"))],
        copy: ("Copy Request ID", id.into()),
        markdown: kit::fenced(&ui::bounded(&format!("{method} https://{host}{path}"), 2000)),
        facts: vec![
            kit::tagged("Status", status.to_string(), color), kit::fact("Timestamp", kit::moment(text(row, "timestamp"), "%b %-d, %Y %H:%M:%S")),
            kit::fact("Total Duration", time("totalDuration")), kit::fact("Upstream Duration", time("upstreamRqDuration")), Fact::Line,
            line("Host", "host"), line("Client IP", "srcIp"), line("Edge Region", "edgeRegion"), line("User Agent", "clientUa"), line("Request ID", "requestId"),
            line("Bytes Sent", "txBytes"), line("Bytes Received", "rxBytes"), kit::fact("Upstream Errors", upstream_errors(text(row, "upstreamErrors"))),
        ],
    }
}

/// `room` is how many bytes one line may take in the view: all of them together have a limit.
fn log_look(row: &Value, room: usize) -> Look {
    let (message, level) = (text(row, "message"), text(row, "level"));
    let (icon, color) = match level {
        "error" => ("xmark", "red"),
        "warn" => ("warning", "yellow"),
        _ => ("circle", "secondary-text"),
    };
    let mut facts = vec![kit::fact("Timestamp", kit::moment(text(row, "timestamp"), "%b %-d, %Y %H:%M:%S")), kit::tagged("Level", level, color), Fact::Line];
    let mut used = 0;
    for one in array(&row["attributes"]) {
        let (name, value) = (one[0].as_str().unwrap_or_default(), ui::clean_line(one[1].as_str().unwrap_or_default(), 500));
        used += name.len() + value.len() + 100;
        if used > room / 2 {
            break;
        }
        facts.push(kit::fact(name, value));
    }
    Look { title: message.trim().into(), icon: kit::icon(icon, color), accessories: vec![], copy: ("Copy Message", message.into()), markdown: kit::fenced(&ui::bounded(message, room / 2)), facts }
}

pub fn draw(screen: &Value, view: &mut View) -> Page {
    let place = Place::of(screen);
    let (_, title, flag) = TYPES.into_iter().find(|(id, ..)| *id == text(screen, "type")).unwrap_or(TYPES[0]);
    let id = text(&screen["deployment"], "id");
    let (http, details) = (screen["type"] == "http", screen["details"] == true);
    let (found, hidden) = kit::window(screen, array(&screen["rows"]).iter().enumerate().rev(), |(_, row)| {
        if http { format!("{} {} {} {} {}", text(row, "method"), text(row, "path"), text(row, "host"), text(row, "requestId"), kit::show(&row["httpStatus"])) } else { text(row, "message").to_owned() }
    });
    let mut common = vec![view.action("Open in Railway", "open", place.deployment_url(id))];
    kit::key(view, &["cmd"], "o");
    if !array(&screen["rows"]).is_empty() {
        common.push(view.action("Copy All Logs", "copy-logs", Value::Null));
    }
    common.extend([kit::copy(view, "Copy CLI Command", &place.command("logs", &format!("{flag} {}", api::plain(id))), "Copied CLI Command"), kit::refresh(view)]);
    let toggle = view.action(if details { "Hide Details" } else { "Show Details" }, "details", Value::Null);
    kit::key(view, &["cmd", "shift"], "d");
    let room = (1_000_000 / found.len().max(1)).min(8000);
    let mut rows = vec![];
    for (index, row) in found {
        let look = if http { http_look(row) } else { log_look(row, room) };
        let mut actions = vec![toggle.clone()];
        if !look.copy.1.is_empty() {
            actions.push(kit::copy(view, look.copy.0, &look.copy.1, "Copied"));
        }
        actions.extend(common.iter().cloned());
        let mut accessories = look.accessories;
        accessories.push(kit::note(kit::moment(text(row, "timestamp"), "%H:%M:%S")));
        if details {
            accessories.truncate(usize::from(http));
        }
        let mut item = Row { id: &format!("{}-{index}", text(row, "timestamp")), title: &look.title, icon: look.icon, accessories, actions, ..Row::default() }.build();
        if details {
            kit::aside(&mut item, &look.markdown, look.facts);
        }
        rows.push(item);
    }
    let empty = rows.is_empty();
    if empty {
        let title = if screen["live"] == true { "Waiting for Logs…".into() } else { format!("No {title}") };
        rows.push(kit::nothing(screen, &title, "", &common));
    }
    rows.push(view.dropdown("Log Type", text(screen, "type"), "log-type", TYPES.iter().map(|(id, title, _)| (*id, *title))));
    let mut root = kit::searchable(screen, if http { "Filter by path, status, or request ID" } else { "Filter logs" }, hidden, rows);
    root["props"]["isShowingDetail"] = json!(details && !empty);
    Page::new(format!("{} · {title}", place.service_name), root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_of_the_terminal_go() {
        assert_eq!(plain("\u{1b}[1;32mГотово\u{1b}[0m 😀"), "Готово 😀");
        assert_eq!((plain(""), plain("a\u{1b}[")), (String::new(), "a".into()));
        assert_eq!(plain("[31m]"), "[31m]");
    }

    #[test]
    fn levels() {
        let of = |severity: &str, name: &str, value: &str| level(severity, &[json!([name, decoded(value)])]);
        assert_eq!([of("info", "", ""), of("WARNING", "", ""), of("", "level", "\"Error\""), of("", "error", "null"), of("", "error", "\"нет\"")], ["info", "warn", "error", "info", "error"]);
    }

    #[test]
    fn errors_of_the_service() {
        assert_eq!(upstream_errors(r#"[{"error":"client closed"},{"x":1},{"error":"b"}]"#), "client closed; b");
        assert_eq!((upstream_errors(""), upstream_errors("broken")), (String::new(), "broken".into()));
        assert_eq!([503, 404, 301, 200].map(status_color), ["red", "orange", "blue", "green"]);
    }

    #[test]
    fn everything_starts_with_the_oldest() {
        let rows = json!([{"timestamp": "1", "message": "a", "method": "GET", "path": "/", "httpStatus": 200, "totalDuration": 5}, {"timestamp": "2", "message": "б"}]);
        assert_eq!(everything(&json!({"type": "build", "rows": rows})), "1 a\n2 б");
        assert!(everything(&json!({"type": "http", "rows": rows})).starts_with("1 GET / 200 5ms\n"));
    }
}
