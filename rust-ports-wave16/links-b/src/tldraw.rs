//! tldraw: a private list of boards. tldraw itself gives a new board its address, so a project made
//! here starts without one and gets it when the user pastes it.
use crate::kit::{self, array, confirm, copy, danger, note, text, typed, After, App, Fault, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use url::Url;

const NEW: &str = "https://www.tldraw.com/new";
const STORE: &str = "projects";
const WRONG_LINK: &str = "Enter the address of a board, such as https://www.tldraw.com/f/abc";

struct Tldraw;

/// The address of one board, not of the start page.
fn board(raw: &str) -> Option<String> {
    let url = Url::parse(&kit::web_url(raw)?).ok()?;
    let place = url.path().trim_matches('/');
    let ours = url.scheme() == "https" && ["tldraw.com", "www.tldraw.com"].contains(&url.host_str()?);
    (ours && !["", "new"].contains(&place)).then(|| url.into())
}

fn name_of(raw: &str) -> Result<String, String> {
    let name = ui::clean_line(raw, 200);
    if name.is_empty() { Err("Enter a name for the project".into()) } else { Ok(name) }
}

fn taken(name: &str) -> String {
    format!("You already have a project called \"{name}\"")
}

/// Saves the address of an existing board. A project that waits for its address gets this one.
fn add(store: &mut Value, name: String, url: String, description: String) -> Result<(), String> {
    let known = &store[&name];
    if known.is_object() && !text(known, "url").is_empty() {
        return Err(taken(&name));
    }
    let description = if description.is_empty() { text(known, "description").to_owned() } else { description };
    store[name] = json!({"url": url, "description": description});
    Ok(())
}

fn edit(store: &mut Value, old: &str, name: String, project: Value) -> Result<(), String> {
    if store[old].is_null() {
        return Err("This project is no longer in the list".into());
    }
    if name != old && !store[&name].is_null() {
        return Err(taken(&name));
    }
    store.as_object_mut().map(|projects| projects.remove(old));
    store[name] = project;
    Ok(())
}

impl App for Tldraw {
    fn home(&self, _command: &str) -> Value {
        json!({"kind": "list"})
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        if screen["kind"] == "edit" {
            if text(screen, "url").is_empty() {
                // Only a suggestion for a project that has no address yet.
                screen["url"] = json!(kit::read_text(ctx, false).await.ok().and_then(|copied| board(&copied)));
            }
            return Ok(());
        }
        let store = sdk::read_store(ctx, STORE).await.map_err(|_| "The saved projects could not be read")?;
        let row = |(name, project): (&String, &Value)| json!({"name": name, "url": text(project, "url"), "description": text(project, "description")});
        screen["rows"] = store.as_object().into_iter().flatten().map(row).collect();
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        if screen["kind"] == "edit" {
            let title = "Edit Project";
            let actions = vec![view.submit("Save", "save", text(screen, "name"))];
            let fields = vec![
                kit::field("TextField", "name", "Name", json!({"required": true, "defaultValue": text(screen, "name")})),
                kit::field("TextField", "url", "Board Address", json!({"placeholder": "https://www.tldraw.com/f/...", "defaultValue": text(screen, "url")})),
                kit::field("TextArea", "description", "Description", json!({"placeholder": "Optional", "defaultValue": text(screen, "description")})),
            ];
            return (title.into(), kit::form(title, fields, actions));
        }
        let mut rows = vec![];
        for (index, project) in array(&screen["rows"]).iter().enumerate() {
            let (name, url) = (text(project, "name"), text(project, "url"));
            let mut form = project.clone();
            form["kind"] = json!("edit");
            let mut actions = match url {
                "" => vec![view.action("Add Board Address", "push", form), view.action("Open tldraw", "open", NEW)],
                _ => vec![view.action("Open in Browser", "open", url), copy(view, "Copy Project URL", url, "Address copied"), view.action("Edit Project Details", "push", form)],
            };
            actions.push(danger(view, "Delete Project", "delete", name));
            let missing = if url.is_empty() { "No address yet" } else { "" };
            rows.push(kit::row(&format!("p{index}"), name, text(project, "description"), vec![note(missing)], actions));
        }
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Projects", "Run Create New Project or Add Existing Project first.", &[]));
        }
        ("tldraw Projects".into(), kit::list(rows, json!({"searchBarPlaceholder": "Search projects"})))
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, _: &mut Value) -> Result<After, Fault> {
        let old = data.as_str().unwrap_or_default().to_owned();
        match verb {
            "save" => {
                let name = name_of(typed(payload, "name"))?;
                let url = match typed(payload, "url") {
                    "" => String::new(),
                    url => board(url).ok_or(WRONG_LINK)?,
                };
                let project = json!({"url": url, "description": ui::bounded(typed(payload, "description"), 2000)});
                sdk::update_store(ctx, STORE, move |store| edit(store, &old, name, project)).await?;
                Ok(After::Done("Project saved".into()))
            }
            "delete" => {
                if !confirm(ctx, "Delete this project?", &format!("\"{old}\" leaves this list. The board itself stays on tldraw."), "Delete Project").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                sdk::update_store(ctx, STORE, move |store| {
                    store.as_object_mut().map(|projects| projects.remove(&old));
                    Ok(())
                })
                .await?;
                Ok(After::Changed("Project deleted".into()))
            }
            _ => Ok(After::Redraw),
        }
    }
}

async fn create(ctx: &ExtensionContext, name: String, description: String) -> CoreResult {
    if !sdk::read_store(ctx, STORE).await?[&name].is_null() {
        return Err(taken(&name));
    }
    ui::open_url(ctx, NEW).await?;
    let project = json!({"url": "", "description": description});
    sdk::update_store(ctx, STORE, move |store| {
        store[name] = project;
        Ok(())
    })
    .await?;
    Ok(sdk::no_view("Project saved. Copy the address of the new board and add it in List Projects."))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "list-projects" {
        return kit::serve(&Tldraw, ctx, command, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let arguments = &payload["argumentValues"];
    let name = name_of(text(arguments, "name"))?;
    let description = ui::bounded(text(arguments, "description").trim(), 2000);
    if command == "create-project" {
        return create(ctx, name, description).await;
    }
    let url = board(text(arguments, "url")).ok_or(WRONG_LINK)?;
    let said = format!("Added \"{name}\" to your projects");
    sdk::update_store(ctx, STORE, move |store| add(store, name, url, description)).await?;
    Ok(sdk::no_view(&said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_boards_are_accepted() {
        assert_eq!(board(" https://www.tldraw.com/f/a_B?d=v1 ").as_deref(), Some("https://www.tldraw.com/f/a_B?d=v1"));
        assert!(board("https://tldraw.com/r/x").is_some());
        for bad in ["", "https://www.tldraw.com", "https://www.tldraw.com/new/", "http://www.tldraw.com/f/a", "https://example.com/f/a", "https://xtldraw.com/f/a", "tldraw 🙂"] {
            assert_eq!(board(bad), None, "{bad}");
        }
    }

    #[test]
    fn projects_keep_unique_names() {
        let mut store = json!({"Ждёт": {"url": "", "description": "d"}});
        add(&mut store, "Ждёт".into(), "u1".into(), String::new()).unwrap();
        assert_eq!(store["Ждёт"], json!({"url": "u1", "description": "d"}));
        assert!(add(&mut store, "Ждёт".into(), "u2".into(), String::new()).unwrap_err().contains("already"));
        add(&mut store, "B".into(), "u2".into(), "x".into()).unwrap();
        assert!(edit(&mut store, "B", "Ждёт".into(), json!({})).unwrap_err().contains("already"));
        assert!(edit(&mut store, "C", "D".into(), json!({})).is_err());
        edit(&mut store, "B", "C".into(), json!({"url": "u3"})).unwrap();
        assert_eq!((&store["B"], &store["C"]["url"]), (&Value::Null, &json!("u3")));
    }
}
