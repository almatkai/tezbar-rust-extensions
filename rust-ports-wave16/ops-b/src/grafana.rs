//! Grafana: dashboards, annotations, Explore, saved queries and common pages.
use crate::{
    api::{self, segment, under, Api},
    kit::{self, array, id, note, tag, text, After, App, Fault, Page, Row, View},
};
use chrono::Utc;
use reqwest::Method;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PAGE: usize = 50;

/// Title, what is there, path. Pages of apps exist only where the app is installed.
const PAGES: [(&str, &str, &str); 20] = [
    ("Home", "Start page", "/"),
    ("Dashboards", "All folders and dashboards", "/dashboards"),
    ("Explore", "Query a data source", "/explore"),
    ("Drilldown", "Look into metrics, logs and traces without a query", "/drilldown"),
    ("Alerting", "Alert rules and notifications", "/alerting"),
    ("Data Sources", "Connected data sources", "/connections/datasources"),
    ("Service Accounts", "Accounts and tokens for programs", "/org/serviceaccounts"),
    ("Incident Response", "On-call and incidents", "/a/grafana-irm-app"),
    ("Service Level Objectives", "SLO overview", "/a/grafana-slo-app/home/insights"),
    ("Synthetic Monitoring", "Checks from outside", "/a/grafana-synthetic-monitoring-app/home"),
    ("Performance Testing", "Load tests with k6", "/a/k6-app"),
    ("Kubernetes", "Clusters and workloads", "/a/grafana-k8s-app/home"),
    ("AWS", "Amazon Web Services", "/a/grafana-csp-app/aws"),
    ("Azure", "Microsoft Azure", "/a/grafana-csp-app/azure"),
    ("Google Cloud", "Google Cloud Platform", "/a/grafana-csp-app/gcp"),
    ("Assistant", "Chat about your data", "/a/grafana-assistant-app?mode=assistant"),
    ("Advisor", "Checks of this Grafana instance", "/a/grafana-advisor-app"),
    ("Cost Management", "Usage and invoices", "/a/grafana-costmanagementui-app/overview"),
    ("Fleet Management", "Collectors", "/a/grafana-collector-app/fleet-management"),
    ("Setup Guide", "First steps", "/a/grafana-setupguide-app/home"),
];

struct Grafana<'a> {
    base: Result<String, Fault>,
    api: Result<Api, Fault>,
    command: &'a str,
}

fn explore(base: &str, source: &str, query: &str) -> String {
    let mut pane = json!({"datasource": source});
    pane["queries"] = if query.is_empty() { json!([{"refId": "A"}]) } else { json!([{"refId": "A", "expr": query}]) };
    under(base, &format!("/explore?schemaVersion=1&panes={}", segment(&json!({"zmo": pane}).to_string())))
}

fn tags(raw: &str) -> Vec<&str> {
    let mut out: Vec<&str> = vec![];
    for tag in raw.split([',', '\n']).map(str::trim).filter(|t| !t.is_empty()) {
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

fn annotation(raw: &Value) -> Option<Value> {
    let title = [text(raw, "text"), text(raw, "metric")].into_iter().find(|t| !t.trim().is_empty())?;
    let by = [text(raw, "newState"), text(raw, "userName")].into_iter().find(|t| !t.is_empty());
    Some(json!({
        "id": id(&raw["id"]), "title": ui::bounded(title, 4000), "by": by,
        "at": raw["time"], "tags": raw["tags"], "dashboard": raw["dashboardUID"],
    }))
}

impl Grafana<'_> {
    fn base(&self) -> &str {
        self.base.as_deref().unwrap_or_default()
    }

    async fn sources(&self) -> Result<Vec<Value>, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let answer = api.get("api/datasources").await?;
        let sources = answer.as_array().ok_or("Grafana sent something that is not a list of data sources.")?;
        Ok(sources.iter().map(|s| json!({"id": s["uid"], "name": s["name"], "type": s["type"], "default": s["isDefault"]})).collect())
    }

    fn dashboards(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::found(screen);
        let rows: Vec<Value> = window.rows.iter().map(|dashboard| {
            let url = under(self.base(), text(dashboard, "url"));
            let actions = vec![
                view.action("Open Dashboard", "visit", json!({"list": "dashboards", "id": dashboard["id"], "url": url})),
                kit::copy(view, "Copy Dashboard URL", &url, "Dashboard URL copied"),
                kit::refresh(view),
            ];
            let mut accessories: Vec<Value> = array(&dashboard["tags"]).iter().take(3).map(|t| tag(t.as_str().unwrap_or_default(), "blue")).collect();
            accessories.push(tag(if dashboard["starred"] == true { "Starred" } else { "" }, "yellow"));
            let icon = kit::icon("document", "orange");
            Row { id: text(dashboard, "id"), title: text(dashboard, "title"), subtitle: text(dashboard, "folder"), icon, accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let refresh = [kit::refresh(view)];
            vec![window.nothing("No Dashboards", "This account can see no dashboard.", &refresh)]
        } else {
            vec![kit::section("Dashboards", window.total, rows)]
        };
        Page::new("Search Dashboards", window.list("Search dashboards", children, json!({})))
    }

    fn annotations(&self, screen: &Value, view: &mut View) -> Page {
        let words = |a: &Value| {
            let tags: Vec<&str> = array(&a["tags"]).iter().filter_map(Value::as_str).collect();
            format!("{} {} {}", text(a, "title"), text(a, "by"), tags.join(" "))
        };
        let window = kit::window(screen, array(&screen["rows"]), words);
        let rows: Vec<Value> = window.rows.iter().enumerate().map(|(index, row)| {
            let (key, title) = (text(row, "id"), text(row, "title"));
            let mut actions = vec![view.action("Update Annotation", "push", json!({"kind": "edit", "id": key, "text": title}))];
            if !text(row, "dashboard").is_empty() {
                actions.push(view.action("Open Dashboard", "open", under(self.base(), &format!("/d/{}", segment(text(row, "dashboard"))))));
            }
            actions.push(kit::copy(view, "Copy Text", title, "Text copied"));
            actions.push(kit::danger(view, "Delete Annotation", "delete", json!({"id": key, "title": title})));
            actions.push(kit::refresh(view));
            let mut accessories: Vec<Value> = array(&row["tags"]).iter().take(3).map(|t| tag(t.as_str().unwrap_or_default(), "blue")).collect();
            accessories.push(note(kit::moment(row["at"].as_f64().unwrap_or(0.0) / 1000.0)));
            let icon = kit::icon("document", "blue");
            Row { id: &format!("{key}-{index}"), title, subtitle: text(row, "by"), icon, accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let actions = [view.action("Create Annotation", "push", json!({"kind": "createAnnotation", "above": true})), kit::refresh(view)];
            vec![window.nothing("No Annotations", "Grafana has no annotation yet.", &actions)]
        } else {
            vec![kit::section("Annotations", window.total, rows)]
        };
        Page::new("Search Annotations", window.list("Search annotations", children, json!({})))
    }

    fn sources_list(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |s| format!("{} {}", text(s, "name"), text(s, "type")));
        let rows: Vec<Value> = window.rows.iter().map(|source| {
            let url = explore(self.base(), text(source, "id"), "");
            let actions = vec![
                view.action("Open in Explore", "visit", json!({"list": "sources", "id": source["id"], "url": url})),
                kit::copy(view, "Copy Explore URL", &url, "Explore URL copied"),
                kit::refresh(view),
            ];
            let accessories = vec![tag(if source["default"] == true { "Default" } else { "" }, "green")];
            let icon = kit::icon("square", "orange");
            Row { id: text(source, "id"), title: text(source, "name"), subtitle: text(source, "type"), icon, accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let refresh = [kit::refresh(view)];
            vec![window.nothing("No Data Sources", "Add a data source in Grafana first.", &refresh)]
        } else {
            vec![kit::section("Data Sources", window.total, rows)]
        };
        Page::new("Explore", window.list("Search data sources", children, json!({})))
    }

    fn queries(&self, screen: &Value, view: &mut View) -> Page {
        let words = |q: &Value| format!("{} {} {}", text(q, "name"), text(q, "query"), text(&q["source"], "name"));
        let window = kit::window(screen, array(&screen["rows"]), words);
        let create = json!({"kind": "createSavedQuery", "above": true});
        let rows: Vec<Value> = window.rows.iter().map(|saved| {
            let (key, name, query) = (text(saved, "id"), text(saved, "name"), text(saved, "query"));
            let title = if name.is_empty() { query } else { name };
            let actions = vec![
                view.action("Open in Explore", "open", explore(self.base(), text(&saved["source"], "id"), query)),
                kit::copy(view, "Copy Query", query, "Query copied"),
                view.action("Create Saved Query", "push", create.clone()),
                kit::danger(view, "Delete Saved Query", "forget", json!({"id": key, "title": title})),
            ];
            let accessories = vec![note(text(&saved["source"], "name"))];
            let icon = kit::icon("terminal", "orange");
            Row { id: key, title, subtitle: if name.is_empty() { "" } else { query }, icon, accessories, actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() {
            let new = [view.action("Create Saved Query", "push", create)];
            vec![window.nothing("No Saved Queries", "Save a PromQL or LogQL query to open it from here.", &new)]
        } else {
            vec![kit::section("Saved Queries", window.total, rows)]
        };
        Page::new("Saved Queries", window.list("Search saved queries", children, json!({})))
    }

    fn pages(&self, screen: &Value, view: &mut View) -> Page {
        let window = kit::window(screen, array(&screen["rows"]), |p| format!("{} {}", text(p, "title"), text(p, "about")));
        let rows: Vec<Value> = window.rows.iter().map(|page| {
            let url = under(self.base(), text(page, "id"));
            let actions = vec![
                view.action("Open in Browser", "visit", json!({"list": "pages", "id": page["id"], "url": url})),
                kit::copy(view, "Copy URL", &url, "URL copied"),
            ];
            Row { id: text(page, "id"), title: text(page, "title"), subtitle: text(page, "about"), icon: kit::icon("globe", "orange"), actions, ..Row::default() }.build()
        }).collect();
        let children = if rows.is_empty() { vec![window.nothing("No Pages", "", &[])] } else { vec![kit::section("Pages", window.total, rows)] };
        Page::new("Grafana Pages", window.list("Search pages", children, json!({})))
    }

    fn form(&self, screen: &Value, view: &mut View) -> Page {
        let plain = |hint: &str| json!({"placeholder": hint});
        let (title, button, verb, fields) = match text(screen, "kind") {
            "edit" => ("Update Annotation", "Update Annotation", "update", vec![kit::field("TextArea", "text", "Text", screen, screen["text"].clone(), json!({}))]),
            "createAnnotation" => ("Create Annotation", "Create Annotation", "annotate", vec![
                kit::field("TextArea", "text", "Text", screen, json!(""), plain("What happened?")),
                kit::field("TextField", "tags", "Tags", screen, json!(""), plain("Optional: deploy, backend")),
            ]),
            _ => {
                let options: Vec<Value> = array(&screen["sources"]).iter().map(|s| json!([s["id"], format!("{} ({})", text(s, "name"), text(s, "type"))])).collect();
                if options.is_empty() {
                    let refresh = [kit::refresh(view)];
                    let empty = ui::empty("List.EmptyView", "No Data Source", "Saved queries need a Prometheus or Loki data source.", &refresh);
                    return Page::new("Create Saved Query", kit::list(vec![empty], json!({})));
                }
                let first = options[0][0].clone();
                ("Create Saved Query", "Save Query", "save", vec![
                    kit::field("TextArea", "query", "Query", screen, json!(""), plain("PromQL or LogQL")),
                    kit::field("TextField", "name", "Name", screen, json!(""), plain("Optional")),
                    kit::field("Dropdown", "datasource", "Data Source", screen, first, json!({"options": options})),
                ])
            }
        };
        let submit = view.submit(button, verb, Value::Null);
        Page::new(title, kit::form(fields, vec![submit]))
    }
}

impl App for Grafana<'_> {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": self.command})
    }

    fn searches(&self, screen: &Value) -> bool {
        text(screen, "kind") == "searchDashboards"
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let now = Utc::now().timestamp();
        self.base.as_ref().map_err(Clone::clone)?;
        match text(screen, "kind") {
            "searchDashboards" => {
                let api = self.api.as_ref().map_err(Clone::clone)?;
                let page = if screen["appending"] == true { screen["page"].as_u64().unwrap_or(1) + 1 } else { 1 };
                let path = format!("api/search?type=dash-db&limit={PAGE}&page={page}&query={}", segment(text(screen, "query")));
                let answer = api.get(&path).await?;
                let found = answer.as_array().ok_or("Grafana sent something that is not a list of dashboards.")?;
                let slim = |d: &Value| json!({"id": d["uid"], "title": d["title"], "folder": d["folderTitle"], "url": d["url"], "tags": d["tags"], "starred": d["isStarred"]});
                let mut rows: Vec<Value> = found.iter().map(slim).collect();
                kit::rank(&mut rows, &kit::visits(ctx, "dashboards").await, now);
                screen["more"] = json!(found.len() >= PAGE);
                screen["page"] = json!(page);
                kit::collect(screen, rows);
            }
            "searchAnnotations" => {
                let api = self.api.as_ref().map_err(Clone::clone)?;
                let answer = api.get("api/annotations?limit=100").await?;
                screen["rows"] = answer.as_array().ok_or("Grafana sent something that is not a list of annotations.")?.iter().filter_map(annotation).collect();
            }
            "explore" => {
                let mut rows = self.sources().await?;
                kit::rank(&mut rows, &kit::visits(ctx, "sources").await, now);
                screen["rows"] = json!(rows);
            }
            "createSavedQuery" => {
                let mut sources = self.sources().await?;
                sources.retain(|s| matches!(text(s, "type"), "prometheus" | "loki"));
                screen["sources"] = json!(sources);
            }
            "listSavedQueries" => screen["rows"] = json!(kit::kept(ctx, "queries").await?),
            "pages" => {
                let mut rows: Vec<Value> = PAGES.iter().map(|(title, about, path)| json!({"id": path, "title": title, "about": about})).collect();
                kit::rank(&mut rows, &kit::visits(ctx, "pages").await, now);
                screen["rows"] = json!(rows);
            }
            // The form needs nothing, but it is better to learn about a missing key before typing.
            _ => self.api.as_ref().map(|_| ()).map_err(Clone::clone)?,
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "searchDashboards" => self.dashboards(screen, view),
            "searchAnnotations" => self.annotations(screen, view),
            "explore" => self.sources_list(screen, view),
            "listSavedQueries" => self.queries(screen, view),
            "pages" => self.pages(screen, view),
            _ => self.form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let api = self.api.as_ref().map_err(Clone::clone)?;
        let form = &payload["formValues"];
        // Back to the list it was opened from, or an empty form for the next one.
        let done = |screen: &mut Value, title: &str| {
            screen["values"] = Value::Null;
            let title = title.to_owned();
            if screen["above"] == true { After::Done(title, String::new()) } else { After::Said(title, String::new()) }
        };
        match verb {
            "annotate" | "update" => {
                let body = text(form, "text").trim();
                if body.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("text", "Enter a text".into())]));
                }
                kit::typed(screen, payload);
                if verb == "update" {
                    api.write(Method::PATCH, &format!("api/annotations/{}", segment(text(screen, "id"))), Some(json!({"text": body}))).await?;
                    return Ok(After::Done("Annotation updated".into(), String::new()));
                }
                api.write(Method::POST, "api/annotations", Some(json!({"text": body, "tags": tags(text(form, "tags"))}))).await?;
                Ok(done(screen, "Annotation created"))
            }
            "delete" => {
                let title = ui::clean_line(text(&data, "title"), 200);
                if !kit::confirm(ctx, "Delete this annotation?", &format!("\"{title}\" will be deleted in Grafana for everyone."), "Delete").await? {
                    return Ok(After::Stay);
                }
                api.write(Method::DELETE, &format!("api/annotations/{}", segment(text(&data, "id"))), None).await?;
                Ok(After::Changed("Annotation deleted".into(), String::new()))
            }
            "save" => {
                let query = text(form, "query").trim();
                let source = array(&screen["sources"]).iter().find(|s| s["id"] == form["datasource"]).cloned();
                let Some(source) = source.filter(|_| !query.is_empty()) else {
                    let error = if query.is_empty() { ("query", "Enter a query".to_owned()) } else { ("datasource", "Choose a data source".to_owned()) };
                    return Err(kit::invalid(screen, payload, &[error]));
                };
                kit::typed(screen, payload);
                let saved = json!({"id": Utc::now().timestamp_micros().to_string(), "query": query, "name": text(form, "name").trim(), "source": source});
                kit::keep(ctx, "queries", move |queries| queries.push(saved)).await?;
                Ok(done(screen, "Query saved"))
            }
            "forget" => {
                let title = ui::clean_line(text(&data, "title"), 200);
                if !kit::confirm(ctx, "Delete this saved query?", &format!("\"{title}\" will be deleted from this computer."), "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::keep(ctx, "queries", move |queries| queries.retain(|q| q["id"] != data["id"])).await?;
                Ok(After::Changed("Query deleted".into(), String::new()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let base = api::address(text(preferences, "rootApiUrl"), "Grafana");
    let connected = base.clone().and_then(|base| {
        let key = api::key(preferences, "apikey", "Grafana", "service account token", None)?;
        let headers = vec![("Authorization", format!("Bearer {key}")), ("Accept", "application/json".into())];
        Ok(Api::new("Grafana", base, &key, headers))
    });
    kit::serve(&Grafana { base, api: connected, command }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explore_links_carry_the_query() {
        let link = explore("https://g.example/grafana", "uid 1", "rate(x{a=\"б\"}[5m]) & 1");
        let url = url::Url::parse(&link).unwrap();
        assert!(link.starts_with("https://g.example/grafana/explore?schemaVersion=1&panes="));
        let panes: Value = serde_json::from_str(&url.query_pairs().find(|(k, _)| k == "panes").unwrap().1).unwrap();
        assert_eq!(panes["zmo"]["datasource"], "uid 1");
        assert_eq!(panes["zmo"]["queries"][0]["expr"], "rate(x{a=\"б\"}[5m]) & 1");
        assert!(!explore("https://g.example", "u", "").contains("expr"));
    }

    #[test]
    fn tags_are_cleaned() {
        assert_eq!(tags(" a, б ,,a\nc d"), ["a", "б", "c d"]);
        assert!(tags(" , ").is_empty());
    }

    #[test]
    fn annotations_without_words_are_left_out() {
        assert!(annotation(&json!({"id": 1, "text": " "})).is_none());
        let shown = annotation(&json!({"id": 1, "metric": "cpu", "newState": "alerting", "time": 1})).unwrap();
        assert_eq!((text(&shown, "id"), text(&shown, "title"), text(&shown, "by")), ("1", "cpu", "alerting"));
    }
}
