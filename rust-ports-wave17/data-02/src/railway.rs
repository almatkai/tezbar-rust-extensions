//! Railway: projects, services, logs, variables, domains, metrics, usage and templates.
mod api;
mod domains;
mod logs;
mod look;
mod numbers;
mod services;
mod templates;
mod variables;

use crate::{kit::{self, array, id, text, After, App, Fault, Page, Row, View}, secrets, tray::{self, Menu, Source}};
use api::{Place, Rail};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

/// The starred projects in the order they were starred, and the chosen workspace.
const STORE: &str = "projects";

struct Railway<'a> {
    command: &'a str,
    rail: Rail,
}

fn picture(url: &str) -> Value {
    if url.starts_with("https://") { json!({"source": url}) } else { kit::icon("box", "secondary-text") }
}

impl App for Railway<'_> {
    fn home(&self, _: &Value) -> Value {
        match self.command {
            "railway-templates" => {
                let mut screen = kit::listing("templates", json!({"details": false}));
                templates::choose(&mut screen, "all");
                screen
            }
            "railway-usage" => kit::listing("usage", json!({})),
            _ => kit::listing("projects", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "templates" => return templates::load(&self.rail, screen).await,
            "readme" => return templates::load_readme(screen).await,
            "variable" | "dns" => return Ok(()),
            _ => self.rail.ready()?,
        }
        match text(screen, "kind") {
            "projects" => {
                let saved = sdk::read_store(ctx, STORE).await?;
                (screen["stars"], screen["workspace"]) = (json!(kit::strings(&saved["stars"])), json!(text(&saved, "workspace")));
                screen["rows"] = json!(self.rail.projects().await?);
                Ok(())
            }
            "services" => services::load(&self.rail, screen).await,
            "deployments" => services::load_deployments(&self.rail, screen).await,
            "logs" => logs::load(&self.rail, screen).await,
            "variables" => variables::load(&self.rail, screen).await,
            "domains" => domains::load(&self.rail, screen).await,
            "metrics" => numbers::load_metrics(&self.rail, screen).await,
            _ => numbers::load_usage(&self.rail, screen).await,
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "projects" => draw_projects(screen, view),
            "services" => services::draw(screen, view),
            "deployments" => services::draw_deployments(screen, view),
            "logs" => logs::draw(screen, view),
            "variables" => variables::draw(screen, view),
            "variable" => variables::draw_form(screen, view),
            "domains" => domains::draw(screen, view),
            "dns" => domains::draw_records(screen, view),
            "metrics" => numbers::draw_metrics(screen, view),
            "templates" => templates::draw(screen, view),
            "readme" => templates::draw_readme(screen, view),
            _ => numbers::draw_usage(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let chosen = kit::given(payload, "value");
        match verb {
            "star" => {
                let project = id(&data["id"]);
                screen["stars"] = json!(kit::change(ctx, STORE, move |saved| toggle(saved, project)).await?);
                // The menu bar item follows the starred projects.
                tray::wake();
                Ok(After::Redraw)
            }
            "workspace" if screen["kind"] == "projects" => {
                screen["workspace"] = json!(chosen);
                kit::remember(ctx, STORE, "workspace", json!(chosen)).await?;
                Ok(After::Redraw)
            }
            "workspace" | "environment" | "range" => {
                screen[verb] = json!(chosen);
                Ok(After::Reload)
            }
            "log-type" => {
                screen["type"] = json!(chosen);
                Ok(After::Reload)
            }
            "template-filter" => {
                templates::choose(screen, chosen);
                Ok(After::Reload)
            }
            "details" => {
                screen["details"] = json!(screen["details"] != true);
                Ok(After::Redraw)
            }
            "run" => services::run(&self.rail, ctx, &data, screen).await,
            "copy-logs" => logs::copy_all(ctx, screen).await,
            "generate-domain" => domains::generate(&self.rail, ctx, screen).await,
            "retry-certificate" => domains::retry(&self.rail, &data).await,
            "readme" => Ok(After::Push(templates::readme_screen(screen, text(&data, "code")))),
            "values" | "edit-variable" | "copy-variable" | "delete-variable" | "save-variable" => variables::act(&self.rail, ctx, verb, &data, payload, screen).await,
            _ => Ok(After::Redraw),
        }
    }
}

/// Adds or takes away a star and returns all of them.
fn toggle(saved: &mut Value, project: String) -> Result<Vec<String>, String> {
    let mut stars = kit::strings(&saved["stars"]);
    let before = stars.len();
    stars.retain(|star| *star != project);
    if stars.len() == before {
        stars.push(project);
    }
    match saved.as_object_mut() {
        Some(saved) => drop(saved.insert("stars".into(), json!(stars))),
        None => *saved = json!({"stars": stars}),
    }
    Ok(stars)
}

/// The workspaces of these projects, in the order they appear.
fn workspaces(projects: &[Value]) -> Vec<(&str, &str)> {
    let mut found: Vec<(&str, &str)> = vec![];
    for workspace in projects.iter().map(|project| &project["workspace"]).filter(|one| one["id"].is_string()) {
        if !found.iter().any(|(id, _)| *id == text(workspace, "id")) {
            found.push((text(workspace, "id"), text(workspace, "name")));
        }
    }
    found
}

/// Projects with their headings: the starred ones first, then by workspace when there are several.
fn arrange<'a>(all: &'a [Value], stars: &[String], chosen: &str) -> Vec<(String, bool, &'a Value)> {
    let groups = workspaces(all);
    let chosen = groups.iter().find(|(id, _)| *id == chosen).map(|(id, _)| *id);
    let visible: Vec<&Value> = all.iter().filter(|project| chosen.is_none_or(|chosen| text(&project["workspace"], "id") == chosen)).collect();
    let is_starred = |project: &Value| stars.iter().any(|star| project["id"] == star.as_str());
    let mut rows: Vec<_> = stars.iter().filter_map(|star| visible.iter().find(|project| project["id"] == star.as_str())).map(|project| ("Starred".to_owned(), true, *project)).collect();
    let others: Vec<&Value> = visible.into_iter().filter(|project| !is_starred(project)).collect();
    if chosen.is_none() && groups.len() > 1 {
        for (id, name) in &groups {
            rows.extend(others.iter().filter(|project| text(&project["workspace"], "id") == *id).map(|project| ((*name).to_owned(), false, *project)));
        }
        rows.extend(others.iter().filter(|project| !project["workspace"]["id"].is_string()).map(|project| ("Projects".to_owned(), false, *project)));
    } else {
        let heading = if rows.is_empty() { "" } else { "Projects" };
        rows.extend(others.into_iter().map(|project| (heading.to_owned(), false, project)));
    }
    rows
}

fn draw_projects(screen: &Value, view: &mut View) -> Page {
    let all = array(&screen["rows"]);
    let chosen = text(screen, "workspace");
    let (found, hidden) = kit::window(screen, arrange(all, &kit::strings(&screen["stars"]), chosen).into_iter(), |(_, _, project)| format!("{} {}", text(project, "name"), text(project, "description")));
    let mut rows = vec![];
    for (heading, starred, project) in found {
        let (id, name) = (text(project, "id"), text(project, "name"));
        let home = api::project_url(id, "");
        let mut ids = vec![view.action("Show Services", "push", services::screen(id, name)), view.action("Project Architecture", "open", home.clone())];
        for (title, page, key) in [("Project Settings", "settings", "s"), ("Project Observability", "observability", "o"), ("Project Logs", "logs", "l")] {
            ids.push(view.action(title, "open", api::project_url(id, page)));
            kit::key(view, &["cmd"], key);
        }
        ids.push(view.action(if starred { "Unstar Project" } else { "Star Project" }, "star", json!({"id": id})));
        ids.push(kit::copy(view, "Copy Project URL", &home, "Copied Project URL"));
        ids.push(kit::copy(view, "Copy CLI Link Command", &format!("railway link --project {}", api::plain(id)), "Copied CLI Command"));
        ids.push(kit::refresh(view));
        let accessories = vec![kit::note(if starred { "★" } else { "" }), kit::note(kit::ago(text(project, "updatedAt")))];
        let icon = kit::icon(if project["isPublic"] == true { "eye" } else { "eye-disabled" }, "secondary-text");
        rows.push((heading, Row { id, title: name, subtitle: text(project, "description"), icon, accessories, actions: ids }.build()));
    }
    let mut children = kit::sections(rows);
    if children.is_empty() {
        let ids = [view.action("Create New Project", "open", format!("{}/new", api::WEB)), kit::refresh(view)];
        children.push(kit::nothing(screen, "Create a New Project", "No projects found", &ids));
    }
    let groups = workspaces(all);
    if groups.len() > 1 {
        let chosen = if groups.iter().any(|(id, _)| *id == chosen) { chosen } else { "all" };
        children.push(view.dropdown("Select Workspace", chosen, "workspace", [("all", "All Workspaces")].into_iter().chain(groups)));
    }
    Page::new("Railway Projects", kit::searchable(screen, "Search projects", hidden, children))
}

/// The menu bar item: the last deployments of the starred projects, or of the last changed ones.
pub struct LastDeploy;

async fn last_deploys(ctx: &ExtensionContext, rail: &Rail) -> Result<Vec<Value>, Fault> {
    let projects = rail.projects().await?;
    let stars = kit::strings(&sdk::read_store(ctx, STORE).await?["stars"]);
    let known: Vec<String> = projects.iter().map(|project| id(&project["id"])).collect();
    let mut wanted: Vec<String> = stars.into_iter().filter(|star| known.contains(star)).take(10).collect();
    if wanted.is_empty() {
        wanted = known.into_iter().take(5).collect();
    }
    let mut found = rail.recent(wanted).await?;
    found.truncate(10);
    Ok(found)
}

fn menu(deploys: &[Value], with_name: bool) -> Menu {
    let mut menu = Menu::named("Railway");
    for (index, one) in deploys.iter().enumerate() {
        let deployment = &one["deployment"];
        let (name, ago) = (text(&one["service"], "name"), kit::ago(text(deployment, "createdAt")));
        let (label, .., sign) = look::status(text(deployment, "status"));
        match index {
            0 => {
                let short: String = if name.chars().count() > 20 { name.chars().take(19).chain(['…']).collect() } else { name.into() };
                menu.title = if with_name { format!("{sign} {short}") } else { sign.to_string() };
                menu.tooltip = format!("Last deploy: {name} · {label} · {ago}");
                menu.label("Last Deploy");
            }
            1 => menu.label("Recent Deploys"),
            _ => {}
        }
        let get = |name: &str| text(&one[name], "id").to_owned();
        let place = Place { project: get("project"), environment: get("environment"), service: get("service"), ..Place::default() };
        let line = format!("{sign} {name} · {label} · {} · {} · {ago}", text(&one["project"], "name"), text(&one["environment"], "name"));
        menu.action(&line, json!({"open": place.deployment_url(text(deployment, "id"))}));
    }
    if deploys.is_empty() {
        menu.label("No deployments yet");
    }
    menu.separator();
    menu.command("Search Projects", "railway-projects");
    menu.action("Open Railway Dashboard", json!({"open": format!("{}/dashboard", api::WEB)}));
    menu
}

impl Source for LastDeploy {
    const KEY: &'static str = "railway-last-deploy";
    const NAME: &'static str = "Last Deploy";
    const EVERY: Duration = Duration::from_secs(5 * 60);

    async fn build(ctx: &ExtensionContext, preferences: &Value) -> Result<Menu, String> {
        let rail = Rail { token: secrets::load(ctx).await?, of_project: preferences["tokenType"] == "project" };
        if rail.token.is_empty() {
            let mut menu = Menu::named("Railway");
            menu.action("Add Railway API Token…", json!({"tray": "settings"}));
            return Ok(menu);
        }
        Ok(menu(&last_deploys(ctx, &rail).await?, preferences["showServiceName"] != false))
    }

    async fn clicked(ctx: &ExtensionContext, data: &Value) -> Result<(), String> {
        ui::open_url(ctx, text(data, "open")).await.map(drop)
    }

    async fn forget(ctx: &ExtensionContext) -> Result<(), String> {
        secrets::remove(ctx).await
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let preferences = &payload["preferences"];
    let token = text(preferences, "railwayApiKey").trim().to_owned();
    if command == LastDeploy::KEY {
        if op != "extension:run-command" {
            return Ok(sdk::unchanged());
        }
        if token.is_empty() {
            secrets::remove(ctx).await?;
        } else {
            secrets::save(ctx, &token).await?;
        }
        return tray::enable::<LastDeploy>(ctx, json!({"tokenType": preferences["tokenType"], "showServiceName": preferences["showServiceName"]})).await;
    }
    let rail = Rail { token, of_project: text(preferences, "tokenType") == "project" };
    kit::serve(&Railway { command, rail }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_are_grouped() {
        let project = |id: &str, workspace: &str| json!({"id": id, "workspace": {"id": workspace, "name": workspace.to_uppercase()}});
        let all = [project("1", "a"), project("2", "b"), project("3", "a"), json!({"id": "4", "workspace": null})];
        let of = |stars: &[&str], chosen: &str| {
            let stars: Vec<String> = stars.iter().map(|star| (*star).to_owned()).collect();
            arrange(&all, &stars, chosen).iter().map(|(heading, _, project)| format!("{heading}{}", text(project, "id"))).collect::<Vec<_>>()
        };
        assert_eq!(of(&["3", "2", "x"], ""), ["Starred3", "Starred2", "A1", "Projects4"]);
        assert_eq!((of(&["3"], "a"), of(&[], "b"), of(&[], "gone").len()), (vec!["Starred3".into(), "Projects1".into()], vec!["2".into()], 4));
    }

    #[test]
    fn stars_come_and_go() {
        let mut saved = json!({"workspace": "w"});
        assert_eq!(toggle(&mut saved, "a".into()).unwrap(), ["a"]);
        assert_eq!(toggle(&mut saved, "b".into()).unwrap(), ["a", "b"]);
        assert_eq!((toggle(&mut saved, "a".into()).unwrap(), &saved), (vec!["b".into()], &json!({"workspace": "w", "stars": ["b"]})));
        assert_eq!(toggle(&mut Value::Null, "a".into()).unwrap(), ["a"]);
    }

    #[test]
    fn the_menu_shows_the_newest() {
        let deploy = |name: &str| json!({"service": {"name": name, "id": "s"}, "project": {"name": "П", "id": "p"}, "environment": {"name": "production", "id": "e"}, "deployment": {"id": "d", "status": "FAILED", "createdAt": "2026-01-01T00:00:00Z"}});
        let shown = menu(&[deploy("очень-длинное-название-службы"), deploy("b")], true);
        assert_eq!(shown.title, "✗ очень-длинное-назва…");
        assert!(shown.tooltip.contains("Failed") && menu(&[deploy("a")], false).title == "✗" && menu(&[], true).title.is_empty());
    }
}
