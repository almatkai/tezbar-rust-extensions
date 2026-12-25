//! Project Companion: a list of the user's projects with a status and links, kept on this computer.
use crate::kit::{self, array, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "projects";

/// Status, sign and color.
const STATUSES: [(&str, &str, &str); 7] = [
    ("Backlog", "○", "primarytext"),
    ("In Progress", "◔", "yellow"),
    ("Paused", "◑", "orange"),
    ("In Review", "◕", "blue"),
    ("Completed", "●", "green"),
    ("Maintenance", "◍", "magenta"),
    ("Blocked", "■", "red"),
];

/// Field, its name in the form, its name beside a project, and an example.
const LINKS: [(&str, &str, &str, &str); 6] = [
    ("website", "Website", "Website", "Address of the live site"),
    ("backend", "Backend", "Backend", "Shopify, Sanity, WordPress…"),
    ("repo", "Repo", "Repository", "GitHub, GitLab, Bitbucket…"),
    ("roadmap", "Roadmap", "Roadmap", "Jira, Linear, Notion…"),
    ("design", "Design", "Design Files", "Figma, Sketch…"),
    ("other", "Other", "Other", "Any other link"),
];

struct Companion;

/// What the browser gets for a link that was typed without `https://`.
fn address(link: &str) -> String {
    if link.contains("://") { link.to_owned() } else { format!("https://{link}") }
}

fn shortened(link: &str) -> String {
    let start: String = link.chars().take(32).collect();
    if start.len() < link.len() { format!("{start}…") } else { start }
}

fn list_page(screen: &Value, view: &mut View) -> Page {
    let (found, more) = kit::matching(screen, |p| format!("{} {}", text(p, "title"), text(p, "status")));
    let (mut rows, room) = (vec![], kit::room(found.len()));
    for project in found {
        let id = text(project, "id");
        let status = text(project, "status");
        let (_, sign, color) = STATUSES.into_iter().find(|(name, ..)| *name == status).unwrap_or(STATUSES[0]);
        let favorite = text(project, "favorite");
        let mut links: Vec<_> = LINKS.iter().filter(|(field, ..)| !text(project, field).is_empty()).collect();
        links.sort_by_key(|(field, ..)| *field != favorite);
        let mut actions = vec![];
        let starts_with_link = links.first().is_some_and(|(field, ..)| *field == favorite);
        let open = |view: &mut View| -> Vec<String> {
            links.iter().map(|(field, _, name, _)| view.action(&format!("Open {name} in Browser"), "open", address(text(project, field)))).collect()
        };
        if starts_with_link {
            actions.extend(open(view));
        }
        actions.push(create(view));
        actions.push(view.action("Edit Project", "push", json!({"kind": "form", "project": project})));
        kit::key(view, "e");
        actions.push(kit::danger(view, "Delete Project", "delete", json!({"id": id, "title": text(project, "title")})));
        if !starts_with_link {
            actions.extend(open(view));
        }
        let mut row = Row { id, title: text(project, "title"), icon: kit::glyph(sign, color), accessories: vec![kit::tag(status, color)], actions, ..Row::default() }.build();
        let mut facts = vec![("Status", status.to_owned())];
        facts.extend(LINKS.iter().map(|(field, _, name, _)| (*name, shortened(text(project, field)))));
        kit::aside(&mut row, &ui::bounded(text(project, "description"), room), &facts);
        rows.push(row);
    }
    let details = !rows.is_empty();
    let (title, message) =
        if array(&screen["rows"]).is_empty() { ("No Projects Yet", "Create one to keep its status and links here.") } else { ("No Matching Project", "No project has this name or status.") };
    let actions = [create(view)];
    let mut props = kit::searched("Search projects by name or status", screen, more);
    props["isShowingDetail"] = json!(details);
    props["actionIds"] = json!(actions);
    Page::new("Projects", kit::list(kit::rows_or(rows, title, message, &actions), props))
}

fn create(view: &mut View) -> String {
    let id = view.action("Create Project", "push", json!({"kind": "form"}));
    kit::key(view, "n");
    id
}

fn form_page(screen: &Value, view: &mut View) -> Page {
    let project = &screen["project"];
    let new = project.is_null();
    let kept = |field: &str, default: &str| json!(project[field].as_str().unwrap_or(default));
    let statuses: Vec<Value> = STATUSES.iter().map(|(name, ..)| json!([name, name])).collect();
    let mut fields = vec![
        kit::field("TextField", "title", "Title", screen, kept("title", ""), json!({"placeholder": "Name of the project"})),
        kit::field("TextArea", "description", "Project Description", screen, kept("description", ""), json!({"placeholder": "What it is about. Markdown works here."})),
        kit::field("Dropdown", "status", "Status", screen, kept("status", STATUSES[0].0), json!({"options": statuses})),
        ui::node("Form.Separator", json!({}), vec![]),
    ];
    for (field, name, _, example) in LINKS {
        fields.push(kit::field("TextField", field, name, screen, kept(field, ""), json!({"placeholder": example})));
    }
    let choices: Vec<Value> = LINKS.iter().map(|(field, name, ..)| json!([field, name])).collect();
    fields.push(kit::field("Dropdown", "favorite", "Quick Open", screen, kept("favorite", LINKS[0].0), json!({"options": choices})));
    let title = if new { "Create Project" } else { "Edit Project" };
    let save = view.submit(title, "save", project["id"].clone());
    Page::new(title, kit::form(fields, vec![save]))
}

fn new_id() -> String {
    let mut bytes = [0u8; 8];
    // The time alone is enough to tell projects apart that a person creates.
    let _ = getrandom::fill(&mut bytes);
    format!("{:x}-{:x}", kit::now(), u64::from_le_bytes(bytes))
}

impl App for Companion {
    fn home(&self, _payload: &Value) -> Value {
        json!({"kind": "list", "local": true})
    }

    async fn load(&self, ctx: &ExtensionContext, _payload: &Value, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "list" {
            screen["rows"] = kit::saved(ctx, STORE).await?.into();
        }
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if screen["kind"] == "form" { form_page(screen, view) } else { list_page(screen, view) }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        match verb {
            "save" => {
                let title = ui::clean_line(kit::entry(payload, "title"), 300);
                if title.is_empty() {
                    return Err(kit::invalid(screen, payload, &[("title", "Enter a title".into())]));
                }
                kit::typed(screen, payload);
                let old = data.as_str().map(str::to_owned);
                let mut project = json!({"id": old.clone().unwrap_or_else(new_id), "title": title});
                for field in ["description", "status", "favorite"].into_iter().chain(LINKS.map(|(field, ..)| field)) {
                    project[field] = json!(ui::bounded(kit::entry(payload, field), 100_000));
                }
                let edited = old.is_some();
                kit::change(ctx, STORE, move |rows| {
                    match rows.iter_mut().find(|row| old.is_some() && row["id"].as_str() == old.as_deref()) {
                        Some(row) => *row = project,
                        None if old.is_some() => return Err("That project does not exist any more.".into()),
                        None => rows.push(project),
                    }
                    Ok(())
                })
                .await?;
                Ok(After::Done(if edited { "Project Saved" } else { "Project Created" }.into(), title))
            }
            "delete" => {
                let title = text(&data, "title").to_owned();
                let message = format!("“{title}” and its links will be deleted. This cannot be undone.");
                if !kit::confirm(ctx, "Delete This Project?", &message, "Delete Project").await? {
                    return Ok(After::Stay);
                }
                let id = data["id"].clone();
                kit::change(ctx, STORE, move |rows| {
                    rows.retain(|row| row["id"] != id);
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Project Deleted".into(), title))
            }
            _ => Err(Fault::unknown()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Companion, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_links_are_cut_between_characters() {
        assert_eq!(shortened("https://a.example"), "https://a.example");
        assert_eq!(shortened(&"ж🚀".repeat(20)), format!("{}…", "ж🚀".repeat(16)));
    }

    #[test]
    fn links_without_a_scheme_work() {
        assert_eq!([address("example.com/a"), address("http://example.com")], ["https://example.com/a", "http://example.com"]);
    }

    #[test]
    fn ids_differ() {
        assert_ne!(new_id(), new_id());
    }
}
