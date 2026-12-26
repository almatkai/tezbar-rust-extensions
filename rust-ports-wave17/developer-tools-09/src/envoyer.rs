//! Projects of Laravel Envoyer: a list, the last deployment of each, and a button to deploy.
use crate::kit::{self, note, text, After, App, Fault, Page, Row, View};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://envoyer.io/api/projects";
const SITE: &str = "https://envoyer.io/projects";
const KEYS: (&str, &str) = ("Get an API Key", "https://envoyer.io/user/profile#/api");
/// How often the project is asked for a new deployment after one was started.
const LOOKS: u64 = 10;

/// What this extension shows of a project. The answer also holds the project's deployment token,
/// which is dropped here.
fn project(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_u64()?;
    let line = |name: &str| ui::clean_line(text(raw, name), 300);
    Some(json!({
        "id": id, "name": line("name"), "branch": line("branch"), "status": line("status"), "deployment": raw["last_deployment_id"].as_u64(),
        "started": line("deployment_started_at"), "author": line("last_deployment_author"), "when": line("last_deployment_timestamp"),
    }))
}

/// "5 minutes ago". Envoyer writes UTC, with or without a zone.
fn ago(raw: &str, now: DateTime<Utc>) -> String {
    let at = DateTime::parse_from_rfc3339(raw).map(|at| at.to_utc()).or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S").map(|at| at.and_utc()));
    let Ok(at) = at else { return String::new() };
    let seconds = now.signed_duration_since(at).num_seconds().max(0);
    let (count, unit) = if seconds >= 60 { (seconds / 60, "minute") } else { (seconds, "second") };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// The line beside "View Last Deployment".
fn summary(project: &Value, now: DateTime<Utc>) -> String {
    let author = match text(project, "author") {
        "" => String::new(),
        author => format!(" by {author}"),
    };
    match (ago(text(project, "started"), now), text(project, "when")) {
        (ago, _) if !ago.is_empty() => format!("Deployed {ago}{author}"),
        (_, "") => "Never deployed".into(),
        (_, when) => format!("Last deployed {when}{author}"),
    }
}

struct Envoyer {
    key: String,
    open_on_deploy: bool,
}

impl Envoyer {
    fn key(&self) -> Result<&str, Fault> {
        let message = "Enter an Envoyer API key in the extension settings. To start deployments, it needs the scope deployments:create.";
        if self.key.is_empty() { Err(Fault::setup("API Key Needed", message, Some(KEYS))) } else { Ok(&self.key) }
    }

    async fn get(&self, address: &str) -> Result<Value, Fault> {
        let key = self.key()?;
        kit::judge_with_reason(kit::read(|| Request::get(address).bearer(key).header("Accept", "application/json")).await?, "Envoyer")
    }

    async fn one(&self, id: &Value) -> Result<Value, Fault> {
        project(&self.get(&format!("{API}/{id}")).await?["project"]).ok_or_else(|| Fault::titled("Unreadable Answer", "Envoyer sent a project in a form that is not known. Try again later."))
    }

    async fn deploy(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<After, Fault> {
        let key = self.key()?;
        let project = &screen["project"];
        let (id, name, branch) = (project["id"].clone(), text(project, "name").to_owned(), text(project, "branch"));
        let from = if branch.is_empty() { String::new() } else { format!(" from the branch “{branch}”") };
        let message = format!("“{name}” is deployed{from} to all its servers. A deployment that has started goes on without Tezbar.\n\nProject ID: {id}");
        if !kit::confirm(ctx, "Start a New Deployment?", &message, "Deploy").await? {
            return Ok(After::Stay);
        }
        let before = project["deployment"].clone();
        let request = Request::post(format!("{API}/{id}/deployments"), json!({})).bearer(key).header("Accept", "application/json");
        kit::judge_with_reason(kit::write(request).await?, "Envoyer")?;
        // From here the deployment runs, so nothing below may look like a failure of it.
        (screen["live"], screen["before"], screen["looks"]) = (json!(true), before, json!(0));
        if self.open_on_deploy && ui::open_url(ctx, &format!("{SITE}/{id}")).await.is_ok() {
            let _ = ctx.host("host.window.visibility", json!({"visible": false})).await;
        }
        kit::said("New Deployment Started", name)
    }

    fn draw_projects(&self, screen: &Value, view: &mut View) -> Page {
        let (found, hidden) = kit::window(screen, kit::array(&screen["projects"]).iter(), |p| format!("{} {}", text(p, "name"), text(p, "branch")));
        let mut rows = vec![];
        for project in found {
            let mut actions = vec![view.action("Show Details", "push", json!({"kind": "project", "project": project}))];
            kit::link(view, &mut actions, "Open in Browser", &format!("{SITE}/{}", project["id"]));
            actions.push(kit::refresh(view));
            rows.push(Row { id: &project["id"].to_string(), title: text(project, "name"), subtitle: text(project, "when"), icon: kit::icon("🚀", "blue"), actions, ..Row::default() }.build());
        }
        if rows.is_empty() {
            let ids = [kit::refresh(view)];
            rows.push(kit::nothing(screen, "No Projects Found", "Your Envoyer account has no projects this API key can see.", &ids));
        }
        Page::new("Envoyer Projects", kit::searchable(screen, "Search projects", hidden, rows))
    }

    fn draw_project(&self, screen: &Value, view: &mut View) -> Page {
        let project = &screen["project"];
        let (site, deploying) = (format!("{SITE}/{}", project["id"]), text(project, "status") == "deploying");
        let mut row = |id: &str, title: &str, icon: &str, side: String, mut actions: Vec<String>, address: &str| {
            kit::link(view, &mut actions, "Open in Browser", address);
            actions.push(kit::refresh(view));
            Row { id, title, icon: kit::icon(icon, "blue"), accessories: vec![note(side)], actions, ..Row::default() }.build()
        };
        let mut rows = vec![row("overview", "Overview", "≡", String::new(), vec![], &site)];
        let title = if deploying { "View Current Deployment" } else { "View Last Deployment" };
        let address = project["deployment"].as_u64().map_or(site.clone(), |id| format!("{site}/deployments/{id}"));
        rows.push(row("deployment", title, if deploying { "◐" } else { "✓" }, summary(project, Utc::now()), vec![], &address));
        if !deploying {
            let start = view.action("Start New Deployment", "deploy", Value::Null);
            let icon = kit::icon("🚀", "blue");
            rows.push(Row { id: "deploy", title: "Start New Deployment", icon, accessories: vec![note(text(project, "branch"))], actions: vec![start], ..Row::default() }.build());
        }
        Page::new(text(project, "name"), kit::list(rows, json!({"searchBarPlaceholder": "Search"})))
    }
}

impl App for Envoyer {
    fn home(&self, _payload: &Value) -> Value {
        kit::listing("projects", Value::Null)
    }

    async fn load(&self, _ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "projects" {
            let answer = self.get(API).await?;
            let all = answer["projects"].as_array().ok_or_else(|| Fault::titled("Unreadable Answer", "Envoyer sent no list of projects. Try again later."))?;
            screen["projects"] = all.iter().filter_map(project).collect();
            return Ok(());
        }
        screen["project"] = self.one(&screen["project"]["id"]).await?;
        if screen["live"] == true {
            let looks = screen["looks"].as_u64().unwrap_or(LOOKS) + 1;
            screen["looks"] = json!(looks);
            screen["live"] = json!(looks < LOOKS && screen["project"]["deployment"] == screen["before"]);
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "projects" { self.draw_projects(screen, view) } else { self.draw_project(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, _data: Value, _payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        if verb == "deploy" { self.deploy(ctx, screen).await } else { Ok(After::Redraw) }
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let app = Envoyer { key: text(preferences, "envoyer_api_key").trim().to_owned(), open_on_deploy: preferences["open_on_deploy"] != false };
    kit::serve(&app, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_kept_without_its_token() {
        let kept = project(&json!({"id": 7, "name": "Сайт\u{7}", "token": "hook-secret", "last_deployment_id": null})).unwrap();
        assert_eq!((text(&kept, "name"), &kept["deployment"], kept.to_string().contains("hook")), ("Сайт", &Value::Null, false));
        assert_eq!((project(&json!({"id": "7/../8"})), project(&json!(null))), (None, None));
    }

    #[test]
    fn deployments_are_described() {
        let now = DateTime::parse_from_rfc3339("2026-03-01T12:00:00Z").unwrap().to_utc();
        assert_eq!([ago("2026-03-01 11:59:59", now), ago("2026-03-01T11:00:00Z", now), ago("2027-01-01 00:00:00", now), ago("вчера", now)], ["1 second ago", "60 minutes ago", "0 seconds ago", ""]);
        let of = |started: &str, when: &str, author: &str| summary(&json!({"started": started, "when": when, "author": author}), now);
        assert_eq!(of("2026-03-01 11:55:00", "x", "Аня"), "Deployed 5 minutes ago by Аня");
        assert_eq!([of("", "2 days ago", ""), of("", "", "")], ["Last deployed 2 days ago", "Never deployed"]);
    }
}
