//! Links grouped by project, kept on this computer.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use crate::time;
use chrono::Utc;
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};

const STORE: &str = "projects";
const GRAY: &str = "#8E8E93";
const COLORS: [(&str, &str); 8] = [
    (GRAY, "Gray"),
    ("#FF3B30", "Red"),
    ("#FF9500", "Orange"),
    ("#FFCC00", "Yellow"),
    ("#34C759", "Green"),
    ("#007AFF", "Blue"),
    ("#AF52DE", "Purple"),
    ("#FF2D55", "Pink"),
];

struct Hub {
    recent: usize,
}

pub async fn handle(ctx: &ExtensionContext, _: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let recent = kit::pref(payload, "maxRecentProjects").parse().ok().filter(|n| (1..=9).contains(n)).unwrap_or(3);
    kit::serve(&Hub { recent }, ctx, op, payload, state).await
}

/// The opened projects, the most used first.
fn recent(rows: &[Value], count: usize) -> Vec<&Value> {
    let mut used: Vec<&Value> = rows.iter().filter(|project| project["lastUsed"].is_string()).collect();
    used.sort_by(|a, b| {
        let rank = |p: &Value| (p["usageCount"].as_u64().unwrap_or_default(), text(p, "lastUsed").to_owned());
        rank(b).cmp(&rank(a))
    });
    used.truncate(count);
    used
}

/// The address a link opens. Without a scheme it is a web page.
fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    web::safe_link(typed).or_else(|| if typed.contains("://") { None } else { web::safe_link(&format!("https://{typed}")) })
}

fn host(link: &str) -> String {
    url::Url::parse(link).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default()
}

fn links(project: &Value) -> &[Value] {
    kit::array(&project["links"])
}

/// Counts that the project was used.
async fn count(ctx: &ExtensionContext, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    kit::change(ctx, STORE, move |rows| {
        let project = kit::found_mut(rows, &id)?;
        project["usageCount"] = json!(project["usageCount"].as_u64().unwrap_or_default().saturating_add(1));
        project["lastUsed"] = json!(time::iso(Utc::now()));
        Ok(())
    })
    .await
}

impl App for Hub {
    fn home(&self, _: &Value) -> Value {
        json!({"kind": "projects", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        let rows = kit::saved(ctx, STORE).await?;
        if screen["kind"] == "projects" {
            screen["rows"] = json!(rows);
        } else if let Some(id) = screen["project"].as_str() {
            let project = kit::found(&rows, id).ok_or_else(|| Fault::titled("Project Not Found", "It was deleted."))?;
            screen["rows"] = project["links"].clone();
            screen["item"] = project.clone();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        match text(screen, "kind") {
            "links" => links_page(screen, view),
            "project-form" => project_form(screen, view),
            "link-form" => link_form(screen, view),
            _ => self.projects(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let project = text(&data, "project").to_owned();
        match verb {
            "show" => {
                count(ctx, &project).await?;
                screen["stale"] = json!(true);
                Ok(After::Push(json!({"kind": "links", "local": true, "project": project})))
            }
            "visit" => {
                ui::open_url(ctx, text(&data, "url")).await?;
                count(ctx, &project).await?;
                screen["stale"] = json!(true);
                Ok(After::Redraw)
            }
            "open-all" => {
                let rows = kit::saved(ctx, STORE).await?;
                let urls: Vec<String> = kit::found(&rows, &project).map(links).unwrap_or_default().iter().map(|link| text(link, "url").to_owned()).collect();
                if urls.is_empty() {
                    return Err(Fault::titled("No Links", "Add a link to this project first."));
                }
                let question = format!("Open {}?", kit::count(urls.len(), "link"));
                if urls.len() > 5 && !kit::confirm(ctx, &question, "Each one opens in the browser.", "Open All").await? {
                    return Ok(After::Stay);
                }
                for url in &urls {
                    ui::open_url(ctx, url).await?;
                }
                count(ctx, &project).await?;
                Ok(After::Changed("Opened".into(), kit::count(urls.len(), "link")))
            }
            "save-project" => save_project(ctx, payload, screen).await,
            "save-link" => save_link(ctx, payload, screen).await,
            "delete-project" => {
                let message = format!("“{}” and its {} will be deleted.", ui::clean_line(text(&data, "title"), 100), kit::count(data["links"].as_u64().unwrap_or_default() as usize, "link"));
                if !kit::confirm(ctx, "Delete this project?", &message, "Delete").await? {
                    return Ok(After::Stay);
                }
                kit::change(ctx, STORE, move |rows| {
                    rows.retain(|row| row["id"] != project.as_str());
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Project Deleted".into(), String::new()))
            }
            "delete-link" => {
                if !kit::confirm(ctx, "Delete this link?", &ui::clean_line(text(&data, "title"), 200), "Delete").await? {
                    return Ok(After::Stay);
                }
                let link = text(&data, "link").to_owned();
                kit::change(ctx, STORE, move |rows| {
                    let project = kit::found_mut(rows, &project)?;
                    let left: Vec<Value> = links(project).iter().filter(|row| row["id"] != link.as_str()).cloned().collect();
                    project["links"] = json!(left);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Link Deleted".into(), String::new()))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

async fn save_project(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let title = ui::clean_line(kit::entry(payload, "title"), 200);
    if title.is_empty() {
        return Err(kit::invalid(screen, payload, &[("title", "Enter a name".into())]));
    }
    let subtitle = ui::clean_line(kit::entry(payload, "subtitle"), 300);
    let color = COLORS.iter().map(|(hex, _)| *hex).find(|hex| *hex == kit::entry(payload, "color")).unwrap_or(GRAY);
    let (fresh, id, name) = (kit::new_id()?, screen["project"].as_str().map(str::to_owned), title.clone());
    kit::change(ctx, STORE, move |rows| {
        if id.is_none() {
            rows.push(json!({"id": fresh, "links": [], "usageCount": 0, "lastUsed": null}));
        }
        let project = kit::found_mut(rows, id.as_ref().unwrap_or(&fresh))?;
        project["title"] = json!(name);
        project["subtitle"] = json!(subtitle);
        project["color"] = json!(color);
        Ok(())
    })
    .await?;
    Ok(After::Done("Project Saved".into(), title))
}

async fn save_link(ctx: &ExtensionContext, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
    kit::typed(screen, payload);
    let Some(url) = address(kit::entry(payload, "url")) else {
        return Err(kit::invalid(screen, payload, &[("url", "Enter a web address such as example.com/page".into())]));
    };
    let title = Some(ui::clean_line(kit::entry(payload, "title"), 200)).filter(|t| !t.is_empty()).unwrap_or_else(|| host(&url));
    let (project, link, fresh, name) = (text(screen, "project").to_owned(), screen["link"].as_str().map(str::to_owned), kit::new_id()?, title.clone());
    kit::change(ctx, STORE, move |rows| {
        let project = kit::found_mut(rows, &project)?;
        let mut links = links(project).to_vec();
        if let Some(id) = link {
            let link = kit::found_mut(&mut links, &id)?;
            link["title"] = json!(name);
            link["url"] = json!(url);
        } else {
            links.push(json!({"id": fresh, "title": name, "url": url}));
        }
        project["links"] = json!(links);
        Ok(())
    })
    .await?;
    Ok(After::Done("Link Saved".into(), title))
}

impl Hub {
    fn projects(&self, screen: &Value, view: &mut View) -> Page {
        let words = |project: &Value| {
            let mut words = format!("{} {}", text(project, "title"), text(project, "subtitle"));
            for link in links(project) {
                words.push(' ');
                words.push_str(text(link, "title"));
            }
            words
        };
        let (projects, more) = kit::matching(screen, words);
        let create = view.action("New Project", "push", json!({"kind": "project-form"}));
        kit::key(view, "n");
        let mut rows = vec![];
        if text(screen, "query").is_empty() {
            let recent: Vec<Value> = recent(kit::array(&screen["rows"]), self.recent).into_iter().map(|p| project_row(view, p, "recent-", &create)).collect();
            if !recent.is_empty() {
                rows.push(ui::section("Recent Projects", recent));
            }
        }
        let all: Vec<Value> = projects.into_iter().map(|p| project_row(view, p, "", &create)).collect();
        if !all.is_empty() {
            rows.push(ui::section("All Projects", all));
        }
        let empty = kit::array(&screen["rows"]).is_empty();
        let (title, message) = if empty { ("No Projects Yet", "Make one and add its links.") } else { ("No Project Found", "Try other words.") };
        Page::new("Projects", kit::list(kit::rows_or(rows, title, message, &[create]), kit::local("Search projects and links", more)))
    }
}

fn project_row(view: &mut View, project: &Value, prefix: &str, create: &str) -> Value {
    let (id, title, count) = (text(project, "id"), text(project, "title"), links(project).len());
    let mut actions = vec![view.action("Show Links", "show", json!({"project": id}))];
    if count > 0 {
        actions.push(view.action("Open All Links", "open-all", json!({"project": id})));
        kit::key(view, "o");
    }
    actions.push(view.action("Add Link", "push", json!({"kind": "link-form", "project": id})));
    actions.push(view.action("Edit Project", "push", json!({"kind": "project-form", "project": id})));
    kit::key(view, "e");
    actions.push(create.to_owned());
    actions.push(kit::danger(view, "Delete Project", "delete-project", json!({"project": id, "title": title, "links": count})));
    Row {
        id: &format!("{prefix}{id}"),
        title,
        subtitle: text(project, "subtitle"),
        icon: kit::icon("dot", kit::hex(&project["color"]).unwrap_or(GRAY)),
        accessories: vec![kit::note(kit::count(count, "link"))],
        actions,
        ..Row::default()
    }
    .build()
}

fn links_page(screen: &Value, view: &mut View) -> Page {
    let project = &screen["item"];
    let id = text(project, "id");
    let (found, more) = kit::matching(screen, |link| format!("{} {}", text(link, "title"), text(link, "url")));
    let add = view.action("Add Link", "push", json!({"kind": "link-form", "project": id}));
    kit::key(view, "n");
    let all = view.action("Open All Links", "open-all", json!({"project": id}));
    kit::key(view, "o");
    let mut rows = vec![];
    for link in found {
        let (key, title, url) = (text(link, "id"), text(link, "title"), text(link, "url"));
        let actions = vec![
            view.action("Open Link", "visit", json!({"project": id, "url": url})),
            kit::copy(view, "Copy URL", url, "URL copied"),
            view.action("Edit Link", "push", json!({"kind": "link-form", "project": id, "link": key})),
            add.clone(),
            all.clone(),
            kit::danger(view, "Delete Link", "delete-link", json!({"project": id, "link": key, "title": title})),
        ];
        let color = kit::hex(&project["color"]).unwrap_or(GRAY);
        rows.push(Row { id: key, title, subtitle: &host(url), icon: kit::icon("link", color), actions, ..Row::default() }.build());
    }
    let (title, message) = if links(project).is_empty() { ("No Links Yet", "Add the first one.") } else { ("No Link Found", "Try other words.") };
    Page::new(text(project, "title"), kit::list(kit::rows_or(rows, title, message, &[add]), kit::local("Search links", more)))
}

fn project_form(screen: &Value, view: &mut View) -> Page {
    let project = &screen["item"];
    let send = view.submit("Save Project", "save-project", Value::Null);
    let options: Vec<Value> = COLORS.iter().map(|(hex, name)| json!([hex, name])).collect();
    let fields = vec![
        kit::field("TextField", "title", "Name", screen, json!(text(project, "title")), json!({"required": true, "placeholder": "Website"})),
        kit::field("TextField", "subtitle", "Description", screen, json!(text(project, "subtitle")), json!({"placeholder": "Optional"})),
        kit::field("Dropdown", "color", "Color", screen, json!(kit::hex(&project["color"]).unwrap_or(GRAY)), json!({"options": options})),
    ];
    Page::new(if screen["project"].is_null() { "New Project" } else { "Edit Project" }, kit::form(fields, vec![send]))
}

fn link_form(screen: &Value, view: &mut View) -> Page {
    let empty = Value::Null;
    let link = screen["link"].as_str().and_then(|id| kit::found(links(&screen["item"]), id)).unwrap_or(&empty);
    let send = view.submit("Save Link", "save-link", Value::Null);
    let fields = vec![
        kit::field("TextField", "url", "Address", screen, json!(text(link, "url")), json!({"required": true, "placeholder": "https://example.com"})),
        kit::field("TextField", "title", "Name", screen, json!(text(link, "title")), json!({"placeholder": "The site's address if empty"})),
    ];
    Page::new(if link.is_null() { "Add Link" } else { "Edit Link" }, kit::form(fields, vec![send]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_are_the_used_ones() {
        let rows = [
            json!({"id": "a", "usageCount": 2, "lastUsed": "2026-01-01"}),
            json!({"id": "b", "usageCount": 9, "lastUsed": "2026-01-01"}),
            json!({"id": "c", "usageCount": 0, "lastUsed": null}),
            json!({"id": "d", "usageCount": 2, "lastUsed": "2026-02-01"}),
        ];
        let ids = |count| recent(&rows, count).iter().map(|p| text(p, "id").to_owned()).collect::<String>();
        assert_eq!(ids(9), "bda");
        assert_eq!(ids(1), "b");
    }

    #[test]
    fn addresses_are_completed_and_checked() {
        assert_eq!(address(" example.com/страница "), Some("https://example.com/%D1%81%D1%82%D1%80%D0%B0%D0%BD%D0%B8%D1%86%D0%B0".into()));
        assert_eq!(address("http://10.0.0.1:80/x"), Some("http://10.0.0.1/x".into()));
        for bad in ["", "two words", "javascript:alert(1)", "file:///etc/passwd", "ftp://a.b"] {
            assert_eq!(address(bad), None, "{bad}");
        }
        assert_eq!(host("https://пример.рф/x"), "xn--e1afmkfd.xn--p1ai");
    }
}
