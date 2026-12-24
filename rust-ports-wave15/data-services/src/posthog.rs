//! PostHog: feature flags, cohorts, dashboards and persons of one project, and the projects.
use crate::kit::{self, array, aside, collect, copy, note, refresh, show, stamp, tag, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use url::Url;

const PAGE: usize = 100;

struct PostHog {
    preferences: Value,
    command: String,
}

/// What a command lists: path in the API, path on the web site and the word for it.
fn kind(command: &str) -> (&'static str, &'static str, &'static str) {
    match command {
        "cohorts" => ("cohorts", "cohorts", "Cohorts"),
        "dashboards" => ("dashboards", "dashboard", "Dashboards"),
        "persons" => ("persons", "person", "Persons"),
        _ => ("feature_flags", "feature_flags", "Feature Flags"),
    }
}

/// The address of the next page, but only if it stays with the same service.
fn follow(next: &str, base: &str) -> Option<String> {
    let (next, home) = (Url::parse(next).ok()?, Url::parse(base).ok()?);
    (next.scheme() == "https" && next.host_str() == home.host_str() && next.path().starts_with("/api/")).then(|| next.into())
}

/// The API also returns settings and a web hook address of each project; they stay out of here.
fn slim_project(p: &Value) -> Value {
    json!({
        "id": kit::id(&p["id"]), "name": show(&p["name"]), "created": p["created_at"], "timezone": p["timezone"],
        "names": p["person_display_name_properties"], "demo": p["is_demo"],
        "slack": p["slack_incoming_webhook"].as_str().is_some_and(|s| !s.is_empty()),
    })
}

fn slim(command: &str, row: &Value) -> Value {
    let id = kit::id(&row["id"]);
    let person = array(&row["distinct_ids"]).last().map(kit::id).unwrap_or_default();
    let title = ["key", "name"].iter().filter(|k| **k == "name" || command == "feature-flags").map(|k| show(&row[*k])).find(|s| !s.is_empty());
    json!({
        "id": id,
        "target": if command == "persons" { if person.is_empty() { kit::id(&row["uuid"]) } else { person } } else { id.clone() },
        "title": title.unwrap_or_else(|| id.clone()),
        "about": if command == "feature-flags" { show(&row["name"]) } else { show(&row["description"]) },
        "active": row["active"], "count": row["count"], "calculated": row["last_calculation"],
        "created": row["created_at"], "author": row["created_by"]["email"], "deleted": row["deleted"],
        "pinned": row["pinned"], "shared": row["is_shared"],
        "email": row["properties"]["email"],
    })
}

impl PostHog {
    fn base(&self) -> &'static str {
        if text(&self.preferences, "dataRegionURL").contains("eu.posthog.com") { "https://eu.posthog.com" } else { "https://us.posthog.com" }
    }

    fn key(&self) -> Result<&str, Fault> {
        let key = text(&self.preferences, "personalAPIKey").trim();
        let link = Some(("Create a Personal API Key", "https://app.posthog.com/settings/user-api-keys"));
        if key.is_empty() {
            return Err(Fault::setup("Add Your PostHog Key", "Enter a personal API key in the extension settings. It starts with phx_.", link));
        }
        if key.starts_with("phc_") {
            return Err(Fault::setup("This Is a Project Key", "Keys that start with phc_ can only send events. Enter a personal API key, which starts with phx_.", link));
        }
        Ok(key)
    }

    async fn get(&self, url: &str) -> Result<Value, Fault> {
        let key = self.key()?;
        kit::fetch(|| web::Request::get(url).bearer(key).timeout(15)).await
    }

    async fn projects(&self) -> Result<Vec<Value>, Fault> {
        let mut url = Some(format!("{}/api/projects/?limit={PAGE}", self.base()));
        let mut found = vec![];
        for _ in 0..5 {
            let Some(at) = url else { break };
            let body = self.get(&at).await?;
            let Some(rows) = body["results"].as_array() else { return Err("PostHog sent an answer without projects".into()) };
            found.extend(rows.iter().map(slim_project));
            url = body["next"].as_str().and_then(|n| follow(n, self.base()));
        }
        Ok(found)
    }

    /// The chosen project, the one from the settings, or the first.
    fn pick(&self, screen: &Value) -> String {
        let projects = array(&screen["projects"]);
        let known = |id: &str| projects.iter().any(|p| p["id"] == id);
        let (chosen, usual) = (text(screen, "project"), text(&self.preferences, "defaultProjectId").trim());
        if known(chosen) {
            chosen.into()
        } else if known(usual) {
            usual.into()
        } else {
            projects.first().map(|p| text(p, "id").to_owned()).unwrap_or_default()
        }
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> Page {
        let again = refresh(view);
        let mut children: Vec<Value> = array(&screen["projects"])
            .iter()
            .take(500)
            .map(|p| {
                let (id, name) = (text(p, "id"), text(p, "name"));
                let url = format!("{}/project/{}", self.base(), enc(id));
                let actions = vec![
                    view.action("Open in PostHog", "open", url.as_str()),
                    copy(view, "Copy URL", &url, "URL copied"),
                    copy(view, "Copy Project ID", id, "Project ID copied"),
                    again.clone(),
                ];
                let mut item = Row { id, title: name, subtitle: id, keywords: vec![id.into()], actions, ..Row::default() }.build();
                let names: Vec<&str> = array(&p["names"]).iter().filter_map(Value::as_str).collect();
                aside(&mut item, "", &[
                    ("Name", name.into()),
                    ("ID", id.into()),
                    ("Created", stamp(text(p, "created"))),
                    ("Time Zone", show(&p["timezone"])),
                    ("Demo", show(&p["demo"])),
                    ("Persons Are Named By", names.join(", ")),
                    ("Slack", if p["slack"] == true { "Connected".into() } else { String::new() }),
                ]);
                item
            })
            .collect();
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", "No Projects", "Your key sees no projects in this region.", &[again]));
        }
        Page::new("Projects", kit::list(children, json!({"isShowingDetail": any})))
    }
}

impl App for PostHog {
    fn home(&self, payload: &Value) -> Value {
        let term = ui::clean_line(text(&payload["argumentValues"], "term"), 300);
        json!({"server": self.command != "projects", "query": term, "project": ""})
    }

    async fn load(&self, _: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if self.command == "projects" {
            let mut projects = self.projects().await?;
            // The list leaves out some facts, so the first ones are asked for one by one.
            let wanted: Vec<String> = projects.iter().take(20).map(|p| format!("{}/api/projects/{}/", self.base(), enc(text(p, "id")))).collect();
            let key = self.key()?.to_owned();
            let details = kit::fan_out(wanted, 5, |url| {
                let key = key.clone();
                async move { kit::fetch(|| web::Request::get(&url).bearer(&key).timeout(10)).await.ok() }
            })
            .await;
            for (project, detail) in projects.iter_mut().zip(details) {
                if let Some(detail) = detail.map(|d| slim_project(&d)).filter(|d| d["id"] == project["id"]) {
                    *project = detail;
                }
            }
            screen["projects"] = json!(projects);
            return Ok(());
        }
        if !screen["projects"].is_array() {
            screen["projects"] = json!(self.projects().await?);
        }
        let project = self.pick(screen);
        if project.is_empty() {
            return Err(Fault::titled("No Projects", "Your key sees no projects in this region. Check the data region in the settings."));
        }
        let (path, _, _) = kind(&self.command);
        let url = match screen["more"].as_str().filter(|_| screen["appending"] == true) {
            Some(next) => next.to_owned(),
            None => format!("{}/api/projects/{}/{path}/?limit={PAGE}&search={}", self.base(), enc(&project), enc(text(screen, "query"))),
        };
        let body = self.get(&url).await?;
        let Some(rows) = body["results"].as_array() else { return Err("PostHog sent an answer without results".into()) };
        screen["project"] = json!(project);
        screen["more"] = json!(body["next"].as_str().and_then(|n| follow(n, self.base())));
        let query = text(screen, "query").to_lowercase();
        let rows = rows
            .iter()
            .map(|r| slim(&self.command, r))
            // Not every one of these lists searches on the server.
            .filter(|r| self.command == "persons" || query.is_empty() || format!("{} {}", text(r, "title"), text(r, "about")).to_lowercase().contains(&query))
            .collect();
        collect(screen, rows);
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if self.command == "projects" {
            return self.draw_projects(screen, view);
        }
        let again = refresh(view);
        let (_, web_path, title) = kind(&self.command);
        let project = text(screen, "project");
        let detail = matches!(self.command.as_str(), "cohorts" | "dashboards");
        let mut children = vec![];
        for r in array(&screen["rows"]).iter().take(1000) {
            let url = format!("{}/project/{}/{web_path}/{}", self.base(), enc(project), enc(text(r, "target")));
            let name = text(r, "title");
            let actions = vec![
                view.action("Open in PostHog", "open", url.as_str()),
                copy(view, "Copy URL", &url, "URL copied"),
                copy(view, "Copy Name", name, "Name copied"),
                again.clone(),
            ];
            let accessories = match (r["active"].as_bool(), r["deleted"] == true) {
                (_, true) => vec![tag("Deleted", "red")],
                (Some(true), _) => vec![tag("On", "green")],
                (Some(false), _) => vec![tag("Off", "gray")],
                _ => vec![note(show(&r["count"]))],
            };
            let about = if self.command == "persons" { text(r, "email") } else { text(r, "about") };
            let subtitle = if detail || about == name { "" } else { about };
            let mut item = Row { id: text(r, "id"), title: name, subtitle, accessories, actions, ..Row::default() }.build();
            if detail {
                aside(&mut item, "", &[
                    ("Name", name.into()),
                    ("Description", about.into()),
                    ("Persons", show(&r["count"])),
                    ("Last Calculated", stamp(text(r, "calculated"))),
                    ("Pinned", show(&r["pinned"])),
                    ("Shared", show(&r["shared"])),
                    ("Created", stamp(text(r, "created"))),
                    ("Created By", show(&r["author"])),
                    ("Deleted", show(&r["deleted"])),
                ]);
            }
            children.push(item);
        }
        let any = !children.is_empty();
        if !any {
            children.push(ui::empty("List.EmptyView", &format!("No {title} Found"), "Try another search or another project.", &[again]));
        }
        let names: Vec<(&str, &str)> = array(&screen["projects"]).iter().map(|p| (text(p, "id"), text(p, "name"))).collect();
        let chooser = kit::choice(view, "Project", "project", project, true, &names);
        let props = json!({
            "__hasServerSearch": true, "filtering": false, "isShowingDetail": any && detail, "searchBarAccessory": chooser,
            "searchText": screen["query"], "searchBarPlaceholder": format!("Search {}", title.to_lowercase()),
            "pagination": {"hasMore": screen["more"].is_string()},
        });
        Page::new(title, kit::list(children, props))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Redraw)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let app = PostHog { preferences: payload["preferences"].clone(), command: command.into() };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(preferences: Value) -> PostHog {
        PostHog { preferences, command: "cohorts".into() }
    }

    #[test]
    fn pages_never_leave_the_service() {
        let base = "https://us.posthog.com";
        assert!(follow("https://us.posthog.com/api/projects/1/cohorts/?offset=100", base).is_some());
        for bad in ["https://evil.example/api/x", "http://us.posthog.com/api/x", "/api/x", "https://us.posthog.com/other"] {
            assert_eq!(follow(bad, base), None, "{bad}");
        }
    }

    #[test]
    fn keys_and_regions_are_checked() {
        assert!(app(json!({})).key().unwrap_err().settings);
        assert!(app(json!({"personalAPIKey": "phc_x"})).key().unwrap_err().title.contains("Project Key"));
        assert_eq!(app(json!({"personalAPIKey": " phx_1 "})).key().unwrap(), "phx_1");
        assert_eq!(app(json!({"dataRegionURL": "https://eu.posthog.com"})).base(), "https://eu.posthog.com");
        assert_eq!(app(json!({"dataRegionURL": "https://app.posthog.com"})).base(), "https://us.posthog.com");
    }

    #[test]
    fn the_right_project_is_used() {
        let screen = json!({"projects": [{"id": "1"}, {"id": "2"}, {"id": "3"}], "project": ""});
        assert_eq!(app(json!({})).pick(&screen), "1");
        assert_eq!(app(json!({"defaultProjectId": " 2 "})).pick(&screen), "2");
        assert_eq!(app(json!({"defaultProjectId": "9"})).pick(&screen), "1");
        let chosen = json!({"projects": screen["projects"], "project": "3"});
        assert_eq!(app(json!({"defaultProjectId": "2"})).pick(&chosen), "3");
        assert_eq!(app(json!({})).pick(&json!({})), "");
    }

    #[test]
    fn rows_are_named_after_what_they_are() {
        assert_eq!(slim("feature-flags", &json!({"id": 7, "key": "new-ui", "name": "Новый вид"}))["title"], "new-ui");
        let person = slim("persons", &json!({"id": 1, "name": "Анна", "distinct_ids": ["a", "b/c"]}));
        assert_eq!((&person["title"], &person["target"]), (&json!("Анна"), &json!("b/c")));
        assert_eq!(slim("cohorts", &json!({"id": 5}))["title"], "5");
        assert!(!slim_project(&json!({"id": 1, "slack_incoming_webhook": "https://hooks/secret"})).to_string().contains("secret"));
    }
}
