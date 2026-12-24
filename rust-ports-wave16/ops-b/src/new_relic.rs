//! New Relic: finds entities by name and opens them.
use crate::{
    api::{self, Api},
    kit::{self, note, tag, text, words, After, App, Fault, Page, Row, View},
};
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::web::Body;

const TYPES: &str = "type IN ('APPLICATION', 'SERVICE', 'MONITOR', 'HOST', 'DASHBOARD', 'WORKLOAD')";
const QUERY: &str = "query($search: String!, $cursor: String) { actor { entitySearch(query: $search) { results(cursor: $cursor) { nextCursor entities {
name alertSeverity guid entityType reporting permalink
... on ApmApplicationEntityOutline { apmSummary { errorRate responseTimeAverage throughput } }
... on BrowserApplicationEntityOutline { browserSummary { jsErrorRate pageLoadThroughput ajaxRequestThroughput } }
... on InfrastructureHostEntityOutline { hostSummary { cpuUtilizationPercent diskUsedPercent memoryUsedPercent } }
... on SyntheticMonitorEntityOutline { monitorSummary { locationsFailing locationsRunning successRate } }
} } } } }";

const SHORTCUTS: [(&str, &str); 6] = [
    ("All Entities", ""),
    ("Dashboards", "/dashboards"),
    ("Alerts & AI", "/alerts-ai/home"),
    ("APM & Services", "(domain IN ('APM','EXT') AND type IN ('APPLICATION','SERVICE'))"),
    ("Infrastructure Hosts", "(domain='INFRA' AND type='HOST')"),
    ("Logs", "/logger"),
];

struct NewRelic {
    api: Result<Api, Fault>,
    site: &'static str,
}

/// The name and the icon of an entity type that this extension shows.
fn kind(entity: &Value) -> Option<(&'static str, &'static str)> {
    Some(match text(entity, "entityType") {
        "APM_APPLICATION_ENTITY" => ("APM Application", "globe"),
        "THIRD_PARTY_SERVICE_ENTITY" => ("OpenTelemetry Service", "globe"),
        "BROWSER_APPLICATION_ENTITY" => ("Browser Application", "globe"),
        "MOBILE_APPLICATION_ENTITY" => ("Mobile Application", "square"),
        "SYNTHETIC_MONITOR_ENTITY" => ("Synthetic Monitor", "clock"),
        "INFRASTRUCTURE_HOST_ENTITY" => ("Host", "square"),
        "DASHBOARD_ENTITY" => ("Dashboard", "document"),
        "WORKLOAD_ENTITY" => ("Workload", "folder"),
        _ => return None,
    })
}

fn severity(entity: &Value) -> (u8, &'static str) {
    match text(entity, "alertSeverity") {
        "CRITICAL" => (3, "red"),
        "WARNING" => (2, "yellow"),
        "NOT_ALERTING" => (1, "green"),
        _ => (0, "secondaryText"),
    }
}

/// `name LIKE '…'` with the text of the user as a plain word.
fn search(raw: &str) -> String {
    if raw.is_empty() {
        return TYPES.into();
    }
    format!("name LIKE '{}' AND {TYPES}", raw.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// At most two decimals, and none that are zero.
fn number(value: f64) -> String {
    let rounded = format!("{value:.2}");
    rounded.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn status(entity: &Value) -> String {
    let get = |summary: &str, field: &str| entity[summary][field].as_f64();
    let part = |value: Option<f64>, scale: f64, unit: &str| value.map(|v| format!("{}{unit}", number(v * scale)));
    let whole = |value: Option<f64>, unit: &str| value.map(|v| format!("{}{unit}", v.round()));
    let parts = if entity["apmSummary"].is_object() {
        vec![
            part(get("apmSummary", "errorRate"), 100.0, "% errors"),
            // Sent in seconds.
            whole(get("apmSummary", "responseTimeAverage").map(|s| s * 1000.0), " ms"),
            whole(get("apmSummary", "throughput"), " rpm"),
        ]
    } else if entity["browserSummary"].is_object() {
        vec![
            part(get("browserSummary", "jsErrorRate"), 100.0, "% errors"),
            whole(get("browserSummary", "pageLoadThroughput"), " rpm"),
            whole(get("browserSummary", "ajaxRequestThroughput"), " ajax rpm"),
        ]
    } else if entity["hostSummary"].is_object() {
        vec![
            whole(get("hostSummary", "cpuUtilizationPercent"), "% cpu"),
            whole(get("hostSummary", "memoryUsedPercent"), "% memory"),
            whole(get("hostSummary", "diskUsedPercent"), "% disk"),
        ]
    } else if entity["monitorSummary"].is_object() {
        let places = get("monitorSummary", "locationsFailing").zip(get("monitorSummary", "locationsRunning"));
        vec![
            part(get("monitorSummary", "successRate"), 100.0, "% success"),
            places.map(|(failing, all)| format!("{failing} of {all} locations failing")),
        ]
    } else {
        vec![]
    };
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

fn sort(entities: &mut [Value]) {
    entities.sort_by_cached_key(|e| {
        let dashboard = text(e, "entityType") == "DASHBOARD_ENTITY";
        (std::cmp::Reverse(severity(e).0), !dashboard, e["reporting"] == false, text(e, "name").to_lowercase())
    });
}

impl App for NewRelic {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": ""})
    }

    fn searches(&self, _screen: &Value) -> bool {
        true
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let cursor = if screen["appending"] == true { screen["next"].clone() } else { Value::Null };
        let body = json!({"query": QUERY, "variables": {"search": search(text(screen, "query")), "cursor": cursor}});
        let answer = api.read(api.request(Method::POST, "graphql").body(Body::Json(body))).await?;
        let results = &answer["data"]["actor"]["entitySearch"]["results"];
        // GraphQL reports trouble with status 200, sometimes next to a usable answer.
        let Some(entities) = results["entities"].as_array() else {
            let said = tezbar_port_kit::ui::clean_line(text(&answer["errors"][0], "message"), 300);
            if said.to_lowercase().replace('-', " ").contains("api key") {
                return Err(Fault::setup("Key Not Accepted", "New Relic did not accept your key. Check the key and the region in the extension settings.", None));
            }
            let message = if said.is_empty() { "New Relic sent something that is not a list of entities.".into() } else { format!("New Relic said: {said}") };
            return Err(Fault::titled("Search Failed", message));
        };
        let mut rows: Vec<Value> = entities.iter().filter(|e| kind(e).is_some()).cloned().collect();
        sort(&mut rows);
        screen["next"] = results["nextCursor"].clone();
        screen["more"] = json!(results["nextCursor"].is_string());
        kit::collect(screen, rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::found(screen);
        let query = text(screen, "query").to_lowercase();
        let mut children = vec![];
        let shortcuts: Vec<Value> = SHORTCUTS.iter().filter(|(title, _)| title.to_lowercase().contains(&query)).map(|(title, path)| {
            let url = if path.starts_with('(') {
                format!("{}/nr1-core?filters={}", self.site, api::segment(path))
            } else {
                format!("{}{}", self.site, if path.is_empty() { "/nr1-core" } else { path })
            };
            let actions = vec![view.action("Open in New Relic", "open", url.as_str()), kit::copy(view, "Copy URL", &url, "URL copied")];
            Row { id: title, title, icon: kit::icon("link", "green"), actions, ..Row::default() }.build()
        }).collect();
        if !shortcuts.is_empty() {
            children.push(kit::section("Pages", shortcuts.len(), shortcuts));
        }
        let rows: Vec<Value> = window.rows.iter().filter_map(|entity| {
            let (about, icon) = kind(entity)?;
            let url = text(entity, "permalink");
            let (level, color) = severity(entity);
            let actions = vec![
                view.action("Open in New Relic", "open", url),
                kit::copy(view, "Copy URL", url, "URL copied"),
                kit::refresh(view),
            ];
            let accessories = vec![
                note(status(entity)),
                tag(if entity["reporting"] == false { "Not reporting" } else { "" }, "secondaryText"),
                tag(if level > 1 { words(&text(entity, "alertSeverity").to_lowercase()) } else { String::new() }, color),
            ];
            Some(Row { id: text(entity, "guid"), title: text(entity, "name"), subtitle: about, icon: kit::icon(icon, color), accessories, actions, ..Row::default() }.build())
        }).collect();
        if !rows.is_empty() {
            children.push(kit::section("Entities", window.total, rows));
        }
        if children.is_empty() {
            let refresh = [kit::refresh(view)];
            children.push(window.nothing("No Entities", "", &refresh));
        }
        Page::new("New Relic", window.list("Search New Relic", children, json!({})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let (site, base) = match text(preferences, "region") {
        "EU" => ("https://one.eu.newrelic.com", "https://api.eu.newrelic.com"),
        "STAGING" => ("https://one-staging.newrelic.com", "https://staging-api.newrelic.com"),
        _ => ("https://one.newrelic.com", "https://api.newrelic.com"),
    };
    let link = Some(("Get an API Key", "https://one.newrelic.com/api-keys"));
    let api = api::key(preferences, "apiKey", "New Relic", "user API key", link)
        .map(|key| Api::new("New Relic", base, &key, vec![("API-Key", key.clone()), ("Accept", "application/json".into())]));
    kit::serve(&NewRelic { api, site }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_cannot_leave_its_quotes() {
        assert_eq!(search(""), TYPES);
        assert!(search("it's \\ 🚀").starts_with("name LIKE 'it\\'s \\\\ 🚀' AND type IN"));
    }

    #[test]
    fn summaries_skip_what_is_missing() {
        let apm = json!({"apmSummary": {"errorRate": 0.01234, "responseTimeAverage": 0.25, "throughput": 1200.4}});
        assert_eq!(status(&apm), "1.23% errors, 250 ms, 1200 rpm");
        assert_eq!(status(&json!({"apmSummary": {"errorRate": 0, "throughput": null}})), "0% errors");
        assert_eq!(status(&json!({"monitorSummary": {"successRate": 1.0, "locationsFailing": 1, "locationsRunning": 3}})), "100% success, 1 of 3 locations failing");
        assert_eq!(status(&json!({"hostSummary": {"cpuUtilizationPercent": 9.6}})), "10% cpu");
        assert_eq!(status(&json!({})), "");
    }

    #[test]
    fn trouble_comes_first() {
        let row = |name: &str, kind: &str, level: &str, reporting: bool| json!({"name": name, "entityType": kind, "alertSeverity": level, "reporting": reporting});
        let mut rows = [row("b", "", "", true), row("я", "", "", false), row("A", "", "", true), row("d", "DASHBOARD_ENTITY", "", true),
                        row("w", "", "WARNING", false), row("c", "", "CRITICAL", true)];
        sort(&mut rows);
        assert_eq!(rows.iter().map(|r| text(r, "name")).collect::<String>(), "cwdAbя");
    }
}
