//! Gatus: whether the endpoints that a Gatus server watches are up.
use crate::kit::{self, array, copy, detail, icon, note, refresh, show, tag, text, After, Api, App, Fault, Page, Row, View};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The app asks every 30 seconds; the manifest says so.
const POLL: u64 = 30_000;

struct Gatus {
    preferences: Value,
}

/// What the last check says: name, colour and symbol.
fn health(last: &Value) -> (&'static str, &'static str, &'static str) {
    match last["success"].as_bool() {
        Some(true) => ("UP", "green", "check-circle"),
        Some(false) => ("DOWN", "red", "x-mark-circle"),
        None => ("UNKNOWN", "secondary", "question-mark-circle"),
    }
}

fn last(results: &Value) -> Value {
    array(results).last().cloned().unwrap_or(Value::Null)
}

fn percent(share: f64) -> String {
    let rounded = (share * 10_000.0).round() / 100.0;
    if rounded >= 100.0 && share < 1.0 {
        "> 99.99%".into()
    } else if rounded <= 0.0 && share > 0.0 {
        "< 0.01%".into()
    } else {
        format!("{rounded}%")
    }
}

/// Gatus gives durations in nanoseconds.
fn milliseconds(duration: &Value) -> String {
    duration.as_f64().filter(|d| *d > 0.0).map_or_else(String::new, |d| format!("{} ms", (d / 1e6).round()))
}

fn http_status(last: &Value) -> Option<u64> {
    last["status"].as_u64().filter(|s| *s > 0)
}

impl Gatus {
    fn api(&self) -> Result<Api, Fault> {
        let base = kit::server(&self.preferences, "gatusUrl", "Gatus address")?;
        let token = text(&self.preferences, "authToken").trim();
        if !kit::sendable(token) {
            return Err(Fault::setup("Check the Bearer Token", "The token contains characters that cannot be sent.", None));
        }
        let authorization = if token.is_empty() { String::new() } else { format!("Bearer {token}") };
        Ok(Api { base, authorization, own: true })
    }

    fn page_of(&self, key: &str) -> Option<String> {
        Some(format!("{}/endpoints/{}", self.api().ok()?.base, kit::part(key).ok()?))
    }

    fn row(&self, endpoint: &Value, view: &mut View, again: &str) -> Value {
        let (key, name, last) = (text(endpoint, "key"), text(endpoint, "name"), &endpoint["last"]);
        let (label, color, symbol) = health(last);
        let subtitle = match (http_status(last), label) {
            (Some(status), _) => format!("HTTP {status}"),
            (None, "UP") => "OK".into(),
            (None, "DOWN") => "Failed".into(),
            _ => "No data".into(),
        };
        let mut actions = vec![view.action("Show Details", "push", json!({"name": "endpoint", "key": key, "title": name}))];
        if let Some(url) = self.page_of(key) {
            actions.push(view.action("Open in Gatus", "open", url));
        }
        actions.extend([copy(view, "Copy Name", name, "Name copied"), again.to_owned()]);
        Row {
            id: key,
            title: name,
            subtitle: &subtitle,
            icon: icon(symbol, color),
            accessories: vec![note(milliseconds(&last["duration"])), tag(label, color)],
            actions,
            ..Row::default()
        }
        .build()
    }

    fn draw_list(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let window = kit::window(screen, array(&screen["rows"]), |e| [text(e, "name"), text(e, "group"), health(&e["last"]).0].join(" "));
        let mut groups: Vec<(&str, Vec<Value>)> = vec![];
        for endpoint in &window.rows {
            let row = self.row(endpoint, view, &again);
            let group = Some(text(endpoint, "group")).filter(|g| !g.is_empty()).unwrap_or("Without group");
            match groups.iter_mut().find(|(name, _)| *name == group) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((group, vec![row])),
            }
        }
        let mut children: Vec<Value> = groups.into_iter().map(|(name, rows)| kit::section(name, rows.len(), rows)).collect();
        if children.is_empty() {
            children.push(window.nothing("No Endpoints", "Endpoints that your Gatus server watches appear here.", &[again]));
        }
        Page { poll: Some(POLL), ..Page::new("Gatus Statuses", window.list("Search endpoints", children, json!({}))) }
    }

    fn draw_endpoint(&self, screen: &Value, view: &mut View) -> Page {
        let (endpoint, title) = (&screen["endpoint"], text(screen, "title"));
        let last = last(&endpoint["results"]);
        let mut markdown = format!("# {}\n\n**{}**\n\n", ui::escape_markdown(title), health(&last).0);
        for condition in array(&last["conditionResults"]).iter().take(100) {
            let mark = if condition["success"] == true { "✓" } else { "✗" };
            markdown.push_str(&format!("- {mark} {}\n", ui::escape_markdown(&show(&condition["condition"]))));
        }
        for error in array(&last["errors"]).iter().take(20) {
            markdown.push_str(&format!("\n{}\n", ui::escape_markdown(&show(error))));
        }
        let change = array(&endpoint["events"])
            .last()
            .map(|e| format!("{}, {}", kit::words(&text(e, "type").to_lowercase()), kit::stamp(text(e, "timestamp"))))
            .unwrap_or_default();
        let unknown = || "Not available".to_owned();
        let uptime = |key: &str| screen[key].as_f64().filter(|v| (0.0..=1.0).contains(v)).map_or_else(unknown, percent);
        let average = screen["response"].as_f64().filter(|v| *v >= 0.0);
        let rows = [
            ("Group", show(&endpoint["group"])),
            ("Last Check", kit::stamp(text(&last, "timestamp"))),
            ("HTTP Status", http_status(&last).map(|s| s.to_string()).unwrap_or_default()),
            ("Last Response Time", milliseconds(&last["duration"])),
            ("Uptime, 24 Hours", uptime("day")),
            ("Uptime, 7 Days", uptime("week")),
            ("Average Response, 24 Hours", average.map_or_else(unknown, |v| format!("{v} ms"))),
            ("Last Change", change),
        ];
        let mut actions = vec![refresh(view)];
        if let Some(url) = self.page_of(text(screen, "key")) {
            actions.insert(0, view.action("Open in Gatus", "open", url));
        }
        Page { poll: Some(POLL), ..Page::new(title, detail(&markdown, &rows, actions)) }
    }
}

/// One plain number. Older servers do not have these addresses, so a failure is only a gap.
async fn metric(api: &Api, path: &str) -> Value {
    let Ok(reply) = api.request(Method::GET, path).timeout(8).send().await else {
        return Value::Null;
    };
    if !reply.ok() {
        return Value::Null;
    }
    reply.text().trim().parse::<f64>().ok().filter(|n| n.is_finite()).map_or(Value::Null, |n| json!(n))
}

impl App for Gatus {
    fn home(&self, _payload: &Value) -> Value {
        json!({"name": "list"})
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api()?;
        if text(screen, "name") == "endpoint" {
            let path = format!("/api/v1/endpoints/{}", kit::part(text(screen, "key"))?);
            let addresses = ["statuses", "uptimes/24h", "uptimes/7d", "response-times/24h"].map(|end| format!("{path}/{end}"));
            let [statuses, day, week, response] = &addresses;
            let (endpoint, day, week, response) =
                tokio::join!(api.get(statuses), metric(&api, day), metric(&api, week), metric(&api, response));
            screen["endpoint"] = endpoint?;
            (screen["day"], screen["week"], screen["response"]) = (day, week, response);
            return Ok(());
        }
        let body = api.get("/api/v1/endpoints/statuses").await?;
        let Some(endpoints) = body.as_array() else {
            let why = "This does not look like a Gatus server. Check the address in the extension settings.";
            return Err(Fault::setup("Unexpected Answer", why, None));
        };
        let rows: Vec<Value> = endpoints
            .iter()
            .filter(|e| kit::part(text(e, "key")).is_ok())
            .map(|e| json!({"key": e["key"], "name": e["name"], "group": e["group"], "last": last(&e["results"])}))
            .collect();
        screen["rows"] = json!(rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if text(screen, "name") == "endpoint" {
            self.draw_endpoint(screen, view)
        } else {
            self.draw_list(screen, view)
        }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = Gatus { preferences: payload["preferences"].clone() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_check_decides() {
        for (results, expected) in [
            (json!([{"success": true}, {"success": false}]), "DOWN"),
            (json!([{"success": false}, {"success": true}]), "UP"),
            (json!([]), "UNKNOWN"),
            (json!(null), "UNKNOWN"),
            (json!([{"success": "yes"}]), "UNKNOWN"),
        ] {
            assert_eq!(health(&last(&results)).0, expected);
        }
    }

    #[test]
    fn numbers_never_claim_more_than_measured() {
        for (share, expected) in [(1.0, "100%"), (0.99999, "> 99.99%"), (0.9876, "98.76%"), (0.00001, "< 0.01%"), (0.0, "0%")] {
            assert_eq!(percent(share), expected);
        }
        assert_eq!(milliseconds(&json!(12_600_000)), "13 ms");
        assert_eq!(milliseconds(&json!(null)), "");
    }
}
