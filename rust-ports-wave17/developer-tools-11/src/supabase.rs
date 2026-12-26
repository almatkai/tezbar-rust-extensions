//! Supabase: the projects of an account by organization, and the branches of a project. It only reads.
use crate::kit::{self, line, note, tag, text, After, App, Fault, Page, Row, View};
use crate::net::{part, Service};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const API: &str = "https://api.supabase.com/v1";
const DASHBOARD: &str = "https://supabase.com/dashboard";

struct Supabase;

async fn fetch(payload: &Value, path: &str) -> Result<Vec<Value>, Fault> {
    let how = "Make an access token at supabase.com/dashboard/account/tokens and enter it in the extension settings.";
    let token = kit::token(payload, "accessToken", "Access Token", how)?;
    let service = Service { name: "Supabase", secret: token.clone() };
    let answer = service.read(|| web::Request::get(format!("{API}{path}")).bearer(&token)).await?;
    match answer {
        Value::Array(rows) => Ok(rows.into_iter().filter(Value::is_object).collect()),
        _ => Err(service.strange()),
    }
}

fn project_url(id: &str) -> String {
    format!("{DASHBOARD}/project/{}", part(id))
}

fn color(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "active_healthy" | "healthy" | "functions_deployed" | "migrations_passed" => kit::GREEN,
        "coming_up" | "going_down" => kit::YELLOW,
        "inactive" | "paused" => kit::ORANGE,
        _ => kit::GRAY,
    }
}

/// `ACTIVE_HEALTHY` as people read it.
fn wording(status: &str) -> String {
    let words = line(status).replace('_', " ").to_lowercase();
    let mut chars = words.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

fn date(raw: &str) -> String {
    kit::moment(raw).map(kit::day).unwrap_or_default()
}

/// The projects with the name of their organization, the one with the most projects first.
fn grouped(projects: &[Value], organizations: &[Value]) -> Vec<Value> {
    let mut groups: Vec<(&str, Vec<Value>)> = vec![];
    for project in projects.iter().filter(|project| !text(project, "id").is_empty()) {
        let id = text(project, "organization_id");
        let name = organizations.iter().find(|one| text(one, "id") == id).map_or("Unknown Organization", |one| text(one, "name"));
        let row = json!({
            "id": project["id"], "name": project["name"], "region": project["region"], "status": project["status"],
            "created": date(text(project, "created_at")), "org": id, "organization": name,
        });
        match groups.iter_mut().find(|(known, _)| *known == id) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((id, vec![row])),
        }
    }
    groups.sort_by_key(|(_, rows)| std::cmp::Reverse(rows.len()));
    groups.into_iter().flat_map(|(_, rows)| rows).collect()
}

fn projects(screen: &Value, view: &mut View) -> Page {
    let words = |row: &Value| ["name", "region", "organization", "id"].map(|key| text(row, key)).join(" ");
    let (rows, more) = kit::matching(screen, words);
    let mut sections: Vec<(&str, &str, Vec<Value>)> = vec![];
    for row in rows {
        let (id, name, status) = (text(row, "id"), text(row, "name"), text(row, "status"));
        let mut actions = vec![view.action("View Branches", "push", json!({"view": "branches", "local": true, "id": id, "name": name}))];
        actions.push(view.action("Open Dashboard", "open", project_url(id)));
        kit::key(view, "o");
        actions.push(kit::copy(view, "Copy Project Ref", id, "Project ref copied"));
        kit::key(view, "c");
        actions.push(kit::copy(view, "Copy Project URL", &project_url(id), "Project URL copied"));
        kit::shortcut(view, &["cmd", "shift"], "c");
        actions.push(kit::refresh(view));
        let item = Row {
            id,
            title: name,
            subtitle: text(row, "region"),
            icon: kit::tinted("●", color(status)),
            accessories: vec![tag(wording(status), color(status)), note(text(row, "created"))],
            actions,
        };
        match sections.last_mut().filter(|(org, ..)| *org == text(row, "org")) {
            Some((.., items)) => items.push(item.build()),
            None => sections.push((text(row, "org"), text(row, "organization"), vec![item.build()])),
        }
    }
    let children: Vec<Value> = sections.into_iter().map(|(_, name, items)| ui::section(&line(name), items)).collect();
    let children = if children.is_empty() {
        let ids = [view.action("Create a Project", "open", format!("{DASHBOARD}/new")), kit::refresh(view)];
        let searching = !text(screen, "query").trim().is_empty();
        let (title, message) = if searching { ("No Matching Projects", "Try another name or region.") } else { ("No Projects", "Create your first project in the Supabase dashboard.") };
        kit::rows_or(vec![], title, message, &ids)
    } else {
        children
    };
    Page::new("Supabase Projects", kit::list(children, kit::searched("Search projects", screen, more)))
}

fn branches(screen: &Value, view: &mut View) -> Page {
    let url = format!("{}/branches", project_url(text(screen, "id")));
    let (rows, more) = kit::matching(screen, |row| format!("{} {}", text(row, "name"), text(row, "status")));
    let build = |row: &Value| {
        let status = text(row, "status");
        let actions = vec![
            kit::copy(view, "Copy Branch ID", text(row, "id"), "Branch ID copied"),
            kit::copy(view, "Copy Project Ref", text(row, "project_ref"), "Project ref copied"),
            view.action("Open Dashboard", "open", url.as_str()),
            kit::refresh(view),
        ];
        let default = if row["is_default"] == true { tag("Default", kit::BLUE) } else { note("") };
        let updated = date(text(row, "updated_at"));
        Row {
            id: text(row, "id"),
            title: text(row, "name"),
            icon: kit::tinted("⎇", color(status)),
            accessories: vec![default, tag(wording(status), color(status)), note(if updated.is_empty() { updated } else { format!("Updated {updated}") })],
            actions,
            ..Row::default()
        }
        .build()
    };
    let rows: Vec<Value> = rows.into_iter().map(build).collect();
    let ids = [view.action("Open Dashboard", "open", url.as_str()), kit::refresh(view)];
    let rows = kit::rows_or(rows, "No Branches", "This project has no branches that match.", &ids);
    Page::new(format!("Branches of {}", line(text(screen, "name"))), kit::list(rows, kit::searched("Search branches", screen, more)))
}

impl App for Supabase {
    fn home(&self, _: &Value) -> Value {
        json!({"local": true})
    }

    async fn load(&self, _: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["view"] == "branches" {
            let rows = fetch(payload, &format!("/projects/{}/branches", part(text(screen, "id")))).await?;
            let keep = |row: &Value| json!({"id": row["id"], "name": row["name"], "project_ref": row["project_ref"], "is_default": row["is_default"], "status": row["status"], "updated_at": row["updated_at"]});
            screen["rows"] = rows.iter().map(keep).collect();
            return Ok(());
        }
        let (projects, organizations) = tokio::try_join!(fetch(payload, "/projects"), fetch(payload, "/organizations"))?;
        screen["rows"] = grouped(&projects, &organizations).into();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["view"] == "branches" { branches(screen, view) } else { projects(screen, view) }
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Supabase, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_organization_comes_first() {
        let project = |id: &str, org: &str| json!({"id": id, "name": id, "organization_id": org, "status": "ACTIVE_HEALTHY", "created_at": "2026-03-05T12:00:00Z"});
        let rows = grouped(&[project("a", "1"), project("b", "2"), project("c", "2"), json!({"name": 5}), project("d", "9")], &[json!({"id": "1", "name": "Одна"}), json!({"id": "2", "name": "Two"})]);
        let shown: Vec<(&str, &str)> = rows.iter().map(|row| (text(row, "id"), text(row, "organization"))).collect();
        assert_eq!(shown, [("b", "Two"), ("c", "Two"), ("a", "Одна"), ("d", "Unknown Organization")]);
        assert_eq!((wording("ACTIVE_HEALTHY").as_str(), wording("").as_str(), color("PAUSED")), ("Active healthy", "", kit::ORANGE));
        assert_eq!(project_url("../x"), "https://supabase.com/dashboard/project/..%2Fx");
    }
}
