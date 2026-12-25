//! Azure DevOps: repositories, pipelines, pull requests and work items.
mod api;
mod forms;
mod html;
mod items;
mod sprint;

use crate::{kit::{self, array, id, listing, tag, text, After, App, Fault, Page, Row, View}, tray::Menu};
use api::{distinct, person, segment, short_branch, Azure};
use serde_json::{json, Value};
use std::collections::HashMap;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

struct Ado<'a> {
    command: &'a str,
    prefs: &'a Value,
}

impl App for Ado<'_> {
    fn home(&self) -> Value {
        match self.command {
            "my-work-items" => listing("mine", json!({})),
            "sprint-work-items" => listing("sprint", json!({})),
            "search-work-items" => json!({"kind": "found", "server": true}),
            "create-work-item" => json!({"kind": "create"}),
            "search-ado-pipelines" => listing("pipelines", json!({})),
            "search-my-pull-requests" => listing("pulls", json!({})),
            "search-my-pbis" => listing("stories", json!({})),
            _ => listing("repos", json!({})),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let azure = Azure::new(self.prefs)?;
        match text(screen, "kind").to_owned().as_str() {
            "repos" => screen["rows"] = json!(azure.repos().await?),
            "pipelines" => load_pipelines(&azure, screen).await?,
            "pulls" => load_pulls(&azure, screen).await?,
            "stories" => load_stories(&azure, screen).await?,
            "mine" => items::load_mine(&azure, ctx, screen).await?,
            "sprint" => sprint::load(&azure, ctx, screen).await?,
            "found" => items::load_found(&azure, screen).await?,
            "item" => items::load_item(&azure, screen).await?,
            "linked" => items::load_linked(&azure, screen).await?,
            "comments" => items::load_comments(&azure, screen).await?,
            "states" => items::load_states(&azure, screen).await?,
            "move" => items::load_move(&azure, screen).await?,
            "items-settings" => forms::load_items_settings(&azure, ctx, screen).await?,
            "sprint-settings" => forms::load_sprint_settings(&azure, ctx, screen).await?,
            "create" => forms::load_create(&azure, self.prefs, screen).await?,
            "branch" => forms::load_branch(&azure, ctx, screen).await?,
            "hours" => forms::load_hours(&azure, screen).await?,
            _ => {}
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "pipelines" => draw_pipelines(screen, view),
            "pulls" => draw_pulls(screen, view),
            "stories" => draw_stories(screen, view),
            "mine" => items::draw_mine(screen, view),
            "sprint" => sprint::draw(screen, view),
            "found" => items::draw_found(screen, view),
            "item" => items::draw_item(screen, view),
            "linked" => items::draw_linked(screen, view),
            "comments" => items::draw_comments(screen, view),
            "states" => items::draw_states(screen, view),
            "move" => items::draw_move(screen, view),
            "items-settings" => forms::draw_items_settings(screen, view),
            "sprint-settings" => forms::draw_sprint_settings(screen, view),
            "create" => forms::draw_create(screen, view),
            "branch" => forms::draw_branch(screen, view),
            "comment" => forms::draw_comment(screen, view),
            "hours" => forms::draw_hours(screen, view),
            _ => draw_repos(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let value = text(&payload["formValues"], "value");
        match verb {
            "filter" => {
                (screen["filter"], screen["shown"]) = (json!(value), Value::Null);
                return Ok(After::Redraw);
            }
            "sprint" => return sprint::pick(ctx, value, screen).await,
            _ => {}
        }
        let azure = Azure::new(self.prefs)?;
        if let Some(done) = forms::act(&azure, ctx, verb, payload, screen).await {
            return done;
        }
        items::act(&azure, ctx, verb, &data, screen).await
    }
}

/// Rows that open a page and nothing more.
fn draw_plain(screen: &Value, view: &mut View, title: &str, none: (&str, &str), build: impl Fn(&mut View, &Value) -> Value) -> Page {
    let words = |row: &&Value| ["title", "name", "project", "repo", "note", "state"].iter().map(|key| id(&row[*key])).collect::<Vec<_>>().join("\n");
    let filter = text(screen, "filter");
    let (rows, hidden) = kit::window(screen, array(&screen["rows"]).iter().filter(|row| filter.is_empty() || text(row, "project") == filter), words);
    let mut children: Vec<Value> = rows.into_iter().map(|row| build(view, row)).collect();
    if children.is_empty() {
        let ids = vec![kit::refresh(view)];
        children.push(kit::nothing(screen, none.0, none.1, &ids));
    }
    let hint = format!("Search {}", title.to_lowercase());
    Page::new(title, kit::searchable(screen, &hint, hidden, children))
}

fn page_actions(view: &mut View, url: &str) -> Vec<String> {
    let mut ids = vec![];
    kit::link(view, &mut ids, "Open in Browser", url);
    ids.push(kit::copy(view, "Copy Link", url, "Copied the link"));
    ids
}

fn draw_repos(screen: &Value, view: &mut View) -> Page {
    let mut page = draw_plain(screen, view, "Repositories", ("No Repositories", "The organization has no repository you may see."), |view, repo| {
        let mut ids = page_actions(view, text(repo, "web"));
        ids.push(kit::copy(view, "Copy SSH Address", text(repo, "ssh"), "Copied the SSH address"));
        ids.push(kit::copy(view, "Copy HTTPS Address", text(repo, "https"), "Copied the HTTPS address"));
        ids.push(kit::refresh(view));
        Row { id: text(repo, "id"), title: text(repo, "name"), subtitle: text(repo, "project"), icon: kit::icon("folder", "blue"), accessories: vec![kit::note(text(repo, "branch"))], actions: ids }.build()
    });
    let mut projects = vec![(String::new(), "All Projects".to_owned())];
    projects.extend(distinct(array(&screen["rows"]), "project").into_iter().map(|name| (name.clone(), name)));
    page.root["props"]["searchBarAccessory"] = view.dropdown("Project", text(screen, "filter"), "filter", projects.iter().map(|(value, title)| (value.as_str(), title.as_str())));
    page
}

async fn load_pipelines(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let answer = azure.get(&format!("/{}/_apis/pipelines", segment(&azure.project)), &[("$top", "5000"), ("orderBy", "name asc")]).await?;
    screen["rows"] = array(&answer["value"])
        .iter()
        .map(|line| json!({"id": id(&line["id"]), "name": text(line, "name"), "note": text(line, "folder").trim_matches('\\'), "url": text(&line["_links"]["web"], "href")}))
        .collect();
    Ok(())
}

fn draw_pipelines(screen: &Value, view: &mut View) -> Page {
    draw_plain(screen, view, "Pipelines", ("No Pipelines", "The project has no pipeline you may see."), |view, line| {
        let mut ids = page_actions(view, text(line, "url"));
        ids.push(kit::refresh(view));
        Row { id: text(line, "id"), title: text(line, "name"), subtitle: text(line, "note"), icon: kit::icon("arrowright", "blue"), accessories: vec![], actions: ids }.build()
    })
}

fn pull(azure: &Azure, raw: &Value) -> Value {
    let (repo, number) = (&raw["repository"], id(&raw["pullRequestId"]));
    let (name, project) = (text(repo, "name"), text(&repo["project"], "name"));
    json!({
        "id": number, "title": text(raw, "title"), "repo": name, "project": project, "draft": raw["isDraft"] == true,
        "note": format!("{} → {}", short_branch(text(raw, "sourceRefName")), short_branch(text(raw, "targetRefName"))),
        "created": text(raw, "creationDate"), "author": person(&raw["createdBy"]),
        "url": azure.page(&format!("/{}/_git/{}/pullrequest/{number}", segment(project), segment(name))),
    })
}

async fn load_pulls(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    // The owner of the token. Without the id Azure DevOps would list everybody's pull requests.
    let who = id(&azure.get("/_apis/connectionData", &[("api-version", "")]).await?["authenticatedUser"]["id"]);
    if who.is_empty() {
        return Err(Fault::titled("Unknown User", "Azure DevOps did not say whose token this is. Try again later."));
    }
    let answer = azure.get("/_apis/git/pullrequests", &[("searchCriteria.creatorId", &who), ("searchCriteria.status", "active"), ("$top", "500")]).await?;
    screen["rows"] = array(&answer["value"]).iter().map(|raw| pull(azure, raw)).collect();
    Ok(())
}

fn draw_pulls(screen: &Value, view: &mut View) -> Page {
    draw_plain(screen, view, "My Pull Requests", ("No Open Pull Requests", "You have no open pull request in this organization."), |view, pull| {
        let mut ids = page_actions(view, text(pull, "url"));
        ids.push(kit::copy(view, "Copy Number", text(pull, "id"), "Copied the number"));
        ids.push(kit::refresh(view));
        let accessories = vec![tag(if pull["draft"] == true { "Draft" } else { "" }, "secondarytext"), kit::note(text(pull, "repo")), kit::note(kit::moment(text(pull, "created"), kit::DAY))];
        Row { id: text(pull, "id"), title: text(pull, "title"), subtitle: text(pull, "note"), icon: kit::icon("branch", "purple"), accessories, actions: ids }.build()
    })
}

async fn load_stories(azure: &Azure, screen: &mut Value) -> Result<(), Fault> {
    let wiql = "SELECT [System.Id] FROM WorkItems WHERE [System.AssignedTo] = @Me AND [System.WorkItemType] = 'Product Backlog Item' AND [System.State] NOT IN ('Done', 'Removed') ORDER BY [System.ChangedDate] DESC";
    let (ids, _) = azure.query("", wiql, 1000).await?;
    screen["rows"] = json!(azure.items(&ids).await?);
    Ok(())
}

fn draw_stories(screen: &Value, view: &mut View) -> Page {
    draw_plain(screen, view, "My Backlog Items", ("No Backlog Items", "No open Product Backlog Item is assigned to you."), |view, item| {
        let mut ids = items::actions(view, item);
        ids.insert(1, view.action("Show Details", "show", text(item, "id")));
        ids.push(kit::refresh(view));
        let state = text(item, "state");
        let accessories = vec![kit::note(text(item, "project")), tag(state, items::state_color(state))];
        Row { id: text(item, "id"), title: text(item, "title"), subtitle: &format!("#{}", text(item, "id")), icon: items::type_icon(text(item, "type")), accessories, actions: ids }.build()
    })
}

// --- the menu ----------------------------------------------------------------------------------

/// The most pull requests one menu holds.
const MENU: usize = 80;

async fn open_pulls(azure: &Azure) -> Result<Vec<Value>, Fault> {
    let projects = azure.projects().await?;
    let answers = kit::fan_out(projects, 6, |project| {
        let azure = azure.clone();
        async move {
            let answer = azure.get(&format!("/{}/_apis/git/pullrequests", segment(&project)), &[("searchCriteria.status", "active"), ("$top", "200")]).await?;
            Ok::<_, Fault>(array(&answer["value"]).iter().map(|raw| pull(&azure, raw)).collect::<Vec<_>>())
        }
    })
    .await;
    let mut all = vec![];
    for answer in answers {
        let mut pulls = answer?;
        pulls.sort_by_key(|pull| text(pull, "repo").to_lowercase());
        all.extend(pulls);
    }
    Ok(all)
}

pub async fn menu(prefs: &Value) -> Menu {
    let line = |title: &str| Menu { title: String::new(), tooltip: "Azure DevOps".into(), items: vec![json!({"id": "note", "title": ui::clean_line(title, 200), "enabled": false})], targets: HashMap::new() };
    if text(prefs, "personalAccessToken").is_empty() {
        return line("Open any Azure DevOps command to connect again");
    }
    let found = match Azure::new(prefs) {
        Ok(azure) => open_pulls(&azure).await,
        Err(fault) => Err(fault),
    };
    match found {
        Ok(pulls) => compose(&pulls),
        Err(fault) => line(&fault.message),
    }
}

fn compose(pulls: &[Value]) -> Menu {
    let count = pulls.len();
    let (mut items, mut targets, mut project) = (vec![], HashMap::new(), "");
    for (index, pull) in pulls.iter().take(MENU).enumerate() {
        if items.is_empty() || text(pull, "project") != project {
            project = text(pull, "project");
            items.push(json!({"id": format!("project-{index}"), "kind": "section", "title": ui::clean_line(project, 80)}));
        }
        let key = format!("pull-{index}");
        let title: String = ui::clean_line(text(pull, "title"), 400).chars().take(70).collect();
        items.push(json!({"id": key, "title": format!("{}: {title}", ui::clean_line(text(pull, "repo"), 60))}));
        targets.insert(key, text(pull, "url").to_owned());
    }
    if count == 0 {
        items.push(json!({"id": "note", "title": "No open pull requests", "enabled": false}));
    } else if count > MENU {
        items.push(json!({"id": "note", "title": format!("{} more", count - MENU), "enabled": false}));
    }
    Menu { title: if count == 0 { String::new() } else { count.to_string() }, tooltip: format!("Azure DevOps: {}", kit::plural(count, "open pull request")), items, targets }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Ado { command, prefs: &payload["preferences"] }, ctx, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_groups_by_project_and_stays_short() {
        let pulls: Vec<Value> = (0..90).map(|n| json!({"project": if n < 2 { "A" } else { "Б" }, "repo": "r", "title": "я".repeat(n * 5), "url": format!("https://a.example/{n}")})).collect();
        let menu = compose(&pulls);
        assert_eq!((menu.items.len(), menu.targets.len(), menu.title.as_str()), (MENU + 3, MENU, "90"));
        assert_eq!((&menu.items[0]["title"], &menu.items[3]["title"]), (&json!("A"), &json!("Б")));
        assert_eq!(menu.items.last().unwrap()["title"], "10 more");
        let ids: std::collections::HashSet<String> = menu.items.iter().map(|item| text(item, "id").to_owned()).collect();
        assert_eq!(ids.len(), menu.items.len());
        assert_eq!(compose(&[]).items[0]["title"], "No open pull requests");
    }
}
