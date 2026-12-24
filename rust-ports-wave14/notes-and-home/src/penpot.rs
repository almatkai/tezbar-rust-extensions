//! Files and projects of a Penpot account.
use crate::shared::{self, Failure, ACTION, DISPOSE, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;

const NAME: &str = "Penpot";
const SITE: &str = "https://design.penpot.app";
const KEY_PAGE: &str = "https://design.penpot.app/#/settings/access-tokens";
const STORE: &str = "penpot";
const MOST: usize = 300;

/// Penpot writes its keys as `projectId` or `project-id`, depending on the request.
fn get<'a>(value: &'a Value, camel: &str) -> &'a Value {
    if !value[camel].is_null() {
        return &value[camel];
    }
    let mut kebab = String::new();
    for c in camel.chars() {
        if c.is_ascii_uppercase() {
            kebab.push('-');
        }
        kebab.push(c.to_ascii_lowercase());
    }
    &value[kebab.as_str()]
}

fn text<'a>(value: &'a Value, camel: &str) -> &'a str {
    get(value, camel).as_str().unwrap_or_default()
}

async fn api(command: &str, token: &str) -> Result<Value, Failure> {
    let request = Request::get(format!("{SITE}/api/rpc/command/{command}"))
        .header("Authorization", format!("Token {token}"))
        .header("Accept", "application/json");
    shared::json(request, NAME, &[token]).await.map_err(|mut failure| {
        if failure.status == 403 {
            // The bot protection in front of Penpot answers with a page instead of data.
            failure.text = "Penpot turned the request away. Check the access token, wait a minute and press Refresh.".into();
        }
        failure
    })
}

fn token(payload: &Value) -> Result<String, String> {
    shared::credential(payload, "accessToken", "Penpot access token")
}

/// Projects sorted by team and name.
fn slim_projects(answer: &Value) -> Vec<Value> {
    let mut all: Vec<Value> = answer
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| shared::plain_id(text(p, "id")) && get(p, "deletedAt").is_null())
        .map(|p| {
            let own = get(p, "isDefaultTeam") == true;
            json!({
                "id": text(p, "id"), "name": shared::line_or(text(p, "name"), 120, "Untitled Project"), "team": text(p, "teamId"),
                "teamName": if own { "Your Penpot".to_owned() } else { shared::line_or(text(p, "teamName"), 80, "Team") }, "changed": get(p, "modifiedAt"),
            })
        })
        .collect();
    all.sort_by_key(|p| (ui::text(p, "teamName").to_lowercase(), ui::text(p, "name").to_lowercase()));
    all
}

/// The projects of each team, in order.
fn by_team(projects: &[Value]) -> Vec<(&str, Vec<&Value>)> {
    let mut teams: Vec<(&str, &str, Vec<&Value>)> = vec![];
    for project in projects {
        let team = ui::text(project, "team");
        match teams.iter_mut().find(|(id, ..)| *id == team) {
            Some((.., members)) => members.push(project),
            None => teams.push((team, ui::text(project, "teamName"), vec![project])),
        }
    }
    teams.into_iter().map(|(_, name, members)| (name, members)).collect()
}

async fn load_projects(token: &str, state: &mut Value) -> Result<(), Failure> {
    if !state["projects"].is_array() {
        state["projects"] = json!(slim_projects(&api("get-all-projects", token).await?));
    }
    Ok(())
}

fn nothing(state: &mut Value, title: &str, head: &str, hint: &str) -> Value {
    let mut view = View::default();
    let ids = [view.action("Open Penpot", "open", SITE), view.action("Refresh", "refresh", Value::Null)];
    let root = shared::list(json!({}), vec![ui::empty("List.EmptyView", head, hint, &ids)]);
    view.finish(state, title, root)
}

async fn projects_view(token: &str, state: &mut Value) -> Result<Value, Failure> {
    load_projects(token, state).await?;
    let projects = shared::rows(state, "projects").to_vec();
    if projects.is_empty() {
        return Ok(nothing(state, "Penpot Projects", "No projects yet", "Create one in Penpot."));
    }
    let mut view = View::default();
    let mut sections = vec![];
    for (team, members) in by_team(&projects[..projects.len().min(MOST)]) {
        let mut rows = vec![];
        for project in members {
            let link = format!("{SITE}/#/dashboard/team/{}/projects/{}", sdk::encode_component(ui::text(project, "team")), ui::text(project, "id"));
            let mut ids = view.link_actions("Open in Browser", "Copy Link", &link);
            ids.push(view.action("Refresh", "refresh", Value::Null));
            let mut row = ui::list_item(ui::text(project, "id"), ui::text(project, "name"), "", Some(&shared::day_text(&project["changed"])), ids);
            row["props"]["keywords"] = json!([team]);
            rows.push(row);
        }
        sections.push(ui::section(team, rows));
    }
    Ok(view.finish(state, "Penpot Projects", shared::list(json!({"searchBarPlaceholder": "Filter by project or team"}), sections)))
}

/// The pictures of the pages of a file. Penpot serves them without a key.
async fn pictures(file: &str, token: &str) -> Vec<String> {
    let answer = api(&format!("get-file-object-thumbnails?file-id={file}"), token).await.unwrap_or_default();
    let links = answer.as_object().into_iter().flatten().filter_map(|(_, value)| value.as_str());
    links
        .filter_map(|link| if shared::plain_id(link) { Some(format!("{SITE}/assets/by-id/{link}")) } else { tezbar_port_kit::web::safe_link(link) })
        .filter(|link| link.starts_with(SITE) && !link.contains([')', '(']))
        .take(12)
        .collect()
}

fn link(project: &str, file: &str) -> String {
    format!("{SITE}/#/workspace/{project}/{file}")
}

async fn files_view(ctx: &ExtensionContext, token: &str, state: &mut Value) -> Result<Value, Failure> {
    load_projects(token, state).await?;
    let projects = shared::rows(state, "projects").to_vec();
    let Some(first) = projects.first() else {
        return Ok(nothing(state, "Penpot Files", "No projects yet", "Create one in Penpot."));
    };
    if !state["project"].is_string() {
        state["project"] = sdk::read_store(ctx, STORE).await.unwrap_or_default()["project"].clone();
    }
    if !projects.iter().any(|p| p["id"] == state["project"]) {
        state["project"] = first["id"].clone();
    }
    let project = ui::text(state, "project").to_owned();
    if !state["files"].is_array() {
        let answer = api(&format!("get-project-files?project-id={project}"), token).await?;
        let mut files: Vec<Value> = answer
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| shared::plain_id(text(f, "id")))
            .map(|f| json!({
                "id": text(f, "id"), "name": shared::line_or(text(f, "name"), 160, "Untitled File"),
                "created": get(f, "createdAt"), "changed": get(f, "modifiedAt"), "picture": text(f, "thumbnailId"),
            }))
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(shared::moment(&f["changed"]).map(|at| at.timestamp_millis())));
        state["files"] = json!(files);
    }
    let files = shared::rows(state, "files").to_vec();
    let mut view = View::default();
    let mut rows = vec![];
    for file in files.iter().take(MOST) {
        let id = ui::text(file, "id");
        let mut ids = view.link_actions("Open in Browser", "Copy Link", &link(&project, id));
        ids.push(view.action("Show Details", "show", id));
        ids.push(view.action("Refresh", "refresh", Value::Null));
        let mut row = ui::list_item(id, ui::text(file, "name"), "", Some(&shared::day_text(&file["changed"])), ids);
        let picture = ui::text(file, "picture");
        if shared::plain_id(picture) {
            row["props"]["icon"] = json!({"source": format!("{SITE}/assets/by-id/{picture}")});
        }
        rows.push(row);
    }
    let body = if rows.is_empty() {
        let refresh = view.action("Refresh", "refresh", Value::Null);
        ui::empty("List.EmptyView", "No files in this project", "Choose another project, or create a file in Penpot.", &[refresh])
    } else {
        ui::section("Files", rows)
    };
    let groups = by_team(&projects)
        .into_iter()
        .map(|(team, members)| {
            let items = members.iter().map(|p| node("List.Dropdown.Item", json!({"value": p["id"], "title": p["name"]}), vec![])).collect();
            node("List.Dropdown.Section", json!({"title": team}), items)
        })
        .collect();
    let choose = view.callback("project", Value::Null);
    let choice = node("List.Dropdown", json!({"tooltip": "Project", "value": project, "actionId": choose}), groups);
    let props = json!({"searchBarPlaceholder": "Filter files", "searchBarAccessory": choice});
    Ok(view.finish(state, "Penpot Files", shared::list(props, vec![body])))
}

async fn file_view(token: &str, state: &mut Value) -> Value {
    let file = shared::rows(state, "files").iter().find(|f| f["id"] == state["open"]).cloned().unwrap_or_default();
    let (id, name) = (ui::text(&file, "id"), ui::text(&file, "name"));
    let mut markdown = format!("# {}\n", ui::escape_markdown(name));
    let pictures = pictures(id, token).await;
    if pictures.is_empty() {
        markdown.push_str("\n*Penpot has no preview of this file yet.*\n");
    }
    for picture in pictures {
        markdown.push_str(&format!("\n![Preview]({picture})\n"));
    }
    let mut view = View::default();
    view.link_actions("Open in Browser", "Copy Link", &link(ui::text(state, "project"), id));
    let row = |title: &str, key: &str| shared::label("Detail", title, &shared::time_text(&file[key]));
    let mut root = shared::detail(&markdown, [row("Changed", "changed"), row("Created", "created")].into_iter().flatten().collect());
    shared::go_back(&mut view, &mut root);
    view.finish(state, name, root)
}

async fn render(ctx: &ExtensionContext, command: &str, payload: &Value, state: &mut Value) -> Value {
    let token = match token(payload) {
        Ok(token) => token,
        Err(text) => return shared::setup(state, NAME, &text, KEY_PAGE),
    };
    let result = match command {
        "search-projects" => projects_view(&token, state).await,
        _ if state["open"].is_string() => return file_view(&token, state).await,
        _ => files_view(ctx, &token, state).await,
    };
    result.unwrap_or_else(|failure| shared::failed(state, NAME, &failure.text, false))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        DISPOSE => return Ok(sdk::unchanged()),
        RUN => *state = json!({}),
        ACTION => {
            if let Some((verb, data)) = ui::route(state, payload) {
                if let Some(done) = shared::common(ctx, &verb, &data).await {
                    return done;
                }
                match verb.as_str() {
                    "show" => state["open"] = data,
                    "back" => state["open"] = Value::Null,
                    "refresh" => {
                        state["projects"] = Value::Null;
                        state["files"] = Value::Null;
                    }
                    "project" => {
                        let id = payload["formValues"]["value"].clone();
                        state["project"] = id.clone();
                        state["files"] = Value::Null;
                        // Only a convenience for the next start.
                        let _ = sdk::update_store(ctx, STORE, move |store| {
                            store["project"] = id;
                            Ok(())
                        })
                        .await;
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Ok(render(ctx, command, payload, state).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_of_writing_keys_are_read() {
        let answer = json!([
            {"id": "p2", "name": "Сайт 🎨", "team-id": "t1", "team-name": "Acme", "modified-at": "2026-01-02T03:04:05Z"},
            {"id": "p1", "name": "App", "teamId": "t1", "teamName": "Acme"},
            {"id": "p3", "name": "", "teamId": "t0", "teamName": "Default", "isDefaultTeam": true},
            {"id": "p/4"}, {"id": "p5", "deletedAt": "2026-01-02T03:04:05Z"}, 7,
        ]);
        let projects = slim_projects(&answer);
        let teams: Vec<(&str, Vec<&str>)> = by_team(&projects).into_iter().map(|(t, m)| (t, m.iter().map(|p| ui::text(p, "name")).collect())).collect();
        assert_eq!(teams, [("Acme", vec!["App", "Сайт 🎨"]), ("Your Penpot", vec!["Untitled Project"])]);
        assert_eq!(projects[1]["changed"], "2026-01-02T03:04:05Z");
        assert!(slim_projects(&json!({"a": 1})).is_empty());
    }
}
