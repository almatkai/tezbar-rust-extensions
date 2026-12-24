//! Supermemory: add memories, search them and manage projects with the user's API key.
use crate::kit::{self, Panel};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web::Request};

const API: &str = "https://api.supermemory.ai";
const RESULTS: usize = 50;
/// All results together stay far below the limit of a session's state.
const MAX_CONTENT: usize = 30_000;
const MAX_MEMORY: usize = 1_000_000;

/// Why a request failed. A rejected key needs another screen than a lost connection.
struct Trouble {
    key: bool,
    text: String,
}

impl From<String> for Trouble {
    fn from(text: String) -> Self {
        Trouble { key: false, text }
    }
}

async fn call(payload: &Value, request: Request) -> Result<Value, Trouble> {
    let reply = request.bearer(&kit::preference(payload, "apiKey")).timeout(20).send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err(Trouble { key: true, text: "Supermemory rejected the API key.".into() });
    }
    let reply = reply.success()?;
    // Deleting answers with an empty body.
    if reply.body.is_empty() { Ok(Value::Null) } else { Ok(reply.json()?) }
}

fn key_screen(state: &mut Value, rejected: bool) -> Value {
    let title = if rejected { "Supermemory rejected the API key" } else { "Supermemory needs an API key" };
    kit::key_needed(state, title, "Create a key on supermemory.ai and add it as \"API Key\" in the extension settings.")
}

/// `[name, tag, description]` of every project.
async fn projects(payload: &Value) -> Result<Value, Trouble> {
    let reply = call(payload, Request::get(format!("{API}/v3/projects"))).await?;
    let list = reply["projects"].as_array().ok_or_else(|| "Supermemory sent an answer Tezbar could not read".to_owned())?;
    Ok(list
        .iter()
        .take(500)
        .map(|p| {
            let name = ui::clean_line(ui::text(p, "name"), 200);
            json!([if name.is_empty() { "Untitled Project" } else { &name }, ui::text(p, "containerTag"), ui::clean_line(ui::text(p, "description"), 300)])
        })
        .collect())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => ("refresh".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:search-text-changed" if command == "search-memories" => ("typed".to_owned(), Value::Null),
        _ => return Ok(sdk::unchanged()),
    };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    if kit::preference(payload, "apiKey").is_empty() {
        return Ok(key_screen(state, false));
    }
    match command {
        "add-memory" => add(ctx, &verb, payload, state).await,
        "search-memories" => search(ctx, &verb, data, payload, state).await,
        _ => manage(&verb, payload, state).await,
    }
}

// ---- Add Memory

/// Each cleared form has new field ids: the app keeps typed text by id. A second click on an
/// already sent form then finds no text, so nothing is stored twice.
fn content_id(state: &Value) -> String {
    format!("content-{}", state["form"].as_u64().unwrap_or(0))
}

async fn add(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "save" => {
            let content = kit::field(payload, &content_id(state)).trim().to_owned();
            if content.is_empty() {
                return Ok(kit::notice("Enter some content first"));
            }
            if content.len() > MAX_MEMORY {
                return Ok(kit::notice("This text is too long for one memory. Split it into parts."));
            }
            let project = kit::field(payload, "project").to_owned();
            let mut body = json!({"content": content});
            if !project.is_empty() {
                body["containerTag"] = json!(project);
            }
            // The form stays as it is, so nothing typed is lost.
            if let Err(trouble) = call(payload, Request::post(format!("{API}/v3/documents"), body)).await {
                return Ok(kit::notice(&format!("Not saved. {}", trouble.text)));
            }
            state["project"] = json!(project);
            state["form"] = json!(state["form"].as_u64().unwrap_or(0) + 1);
            let _ = sdk::update_store(ctx, "choices", move |store| {
                store["project"] = json!(project);
                Ok(())
            })
            .await;
            Ok(kit::with_notice(add_form(state), "Memory added", true))
        }
        "refresh" => {
            if !state["project"].is_string() {
                let stored = sdk::read_store(ctx, "choices").await.unwrap_or_default();
                state["project"] = json!(ui::text(&stored, "project"));
            }
            match projects(payload).await {
                Ok(list) => {
                    state["projects"] = list;
                    state["problem"] = Value::Null;
                }
                Err(trouble) if trouble.key => return Ok(key_screen(state, true)),
                Err(trouble) => state["problem"] = json!(trouble.text),
            }
            Ok(add_form(state))
        }
        _ => Ok(add_form(state)),
    }
}

fn add_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = vec![view.send("Add Memory", "save", Value::Null), view.act("Reload Projects", "refresh", Value::Null), view.act("Open Settings", "settings", Value::Null)];
    let list = state["projects"].clone();
    let option = |value: &str, title: &str| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let mut options = vec![option("", "No Project")];
    options.extend(kit::list(&list).iter().map(|p| option(p[1].as_str().unwrap_or_default(), p[0].as_str().unwrap_or_default())));
    // A project that was deleted meanwhile is not offered again.
    let last = ui::text(state, "project");
    let known = kit::list(&list).iter().any(|p| p[1] == last);
    let mut fields = vec![
        ui::node("Form.TextArea", json!({"id": content_id(state), "title": "Content", "placeholder": "Text or a web address to remember", "value": ""}), vec![]),
        ui::node("Form.Dropdown", json!({"id": "project", "title": "Project", "value": if known { last } else { "" }}), options),
    ];
    if let Some(problem) = state["problem"].as_str() {
        fields.push(ui::node("Form.Description", json!({"text": format!("Projects could not be loaded. {problem}")}), vec![]));
    }
    let root = ui::node("Form", json!({"navigationTitle": "Add Memory", "actionIds": actions}), fields);
    kit::show(view, state, "Add Memory", root)
}

// ---- Search Memories

async fn search(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, state: &mut Value) -> CoreResult {
    let chosen = |state: &Value| kit::list(&state["results"]).iter().find(|r| r["id"] == data).cloned();
    match verb {
        "typed" => {
            state["search"] = json!(ui::clean_line(ui::text(payload, "searchText"), 2000));
            state["open"] = Value::Null;
            // A newer search cancels this one while it waits.
            tokio::time::sleep(Duration::from_millis(250)).await;
            query(payload, state).await
        }
        "filter" => {
            state["filter"] = json!(kit::field(payload, "value"));
            query(payload, state).await
        }
        "refresh" => {
            if state["search"].is_null() {
                state["search"] = json!(ui::clean_line(ui::text(payload, "searchText"), 2000));
            }
            match projects(payload).await {
                Ok(list) => state["projects"] = list,
                Err(trouble) if trouble.key => return Ok(key_screen(state, true)),
                // Searching works without the filter.
                Err(_) => {}
            }
            query(payload, state).await
        }
        "details" => {
            state["open"] = data.clone();
            Ok(memories(state))
        }
        "back" => {
            state["open"] = Value::Null;
            Ok(memories(state))
        }
        "open" => ui::open_url(ctx, data.as_str().unwrap_or_default()).await,
        "copy" => match chosen(state) {
            Some(memory) => kit::copy(ctx, ui::text(&memory, "content"), "Content copied").await,
            None => Ok(memories(state)),
        },
        "remove" => {
            let Some(memory) = chosen(state) else {
                return Ok(memories(state));
            };
            let body = format!("\"{}\" is deleted from your Supermemory account.", kit::clip(ui::text(&memory, "title"), 200));
            if !kit::confirm(ctx, "Remove this memory?", &body, "Remove Memory").await? {
                return Ok(sdk::unchanged());
            }
            let url = format!("{API}/v3/documents/{}", sdk::encode_component(ui::text(&memory, "id")));
            if let Err(trouble) = call(payload, Request::new(Method::DELETE, url)).await {
                return Ok(kit::notice(&format!("Not removed. {}", trouble.text)));
            }
            if let Some(results) = state["results"].as_array_mut() {
                results.retain(|r| r["id"] != data);
            }
            state["open"] = Value::Null;
            Ok(kit::with_notice(memories(state), "Memory removed", true))
        }
        _ => Ok(memories(state)),
    }
}

async fn query(payload: &Value, state: &mut Value) -> CoreResult {
    state["problem"] = Value::Null;
    state["results"] = json!([]);
    let text = ui::text(state, "search").to_owned();
    if text.is_empty() {
        return Ok(memories(state));
    }
    let mut body = json!({"q": text, "limit": RESULTS});
    let filter = ui::text(state, "filter");
    if !filter.is_empty() {
        body["containerTags"] = json!([filter]);
    }
    match call(payload, Request::post(format!("{API}/v3/search"), body)).await {
        Ok(reply) if reply["results"].is_array() => {
            state["results"] = kit::list(&reply["results"]).iter().take(RESULTS).filter_map(memory).collect();
        }
        Ok(_) => state["problem"] = json!("Supermemory sent an answer Tezbar could not read"),
        Err(trouble) if trouble.key => return Ok(key_screen(state, true)),
        Err(trouble) => state["problem"] = json!(trouble.text),
    }
    Ok(memories(state))
}

/// One search result in the form the views use. Without an id it could not be removed.
fn memory(result: &Value) -> Option<Value> {
    let id = result["documentId"].as_str().filter(|id| !id.is_empty())?;
    let parts: Vec<&str> = kit::list(&result["chunks"])
        .iter()
        .filter_map(|c| c.as_str().or_else(|| c["content"].as_str()).or_else(|| c["text"].as_str()))
        .filter(|t| !t.trim().is_empty())
        .collect();
    let title = ui::clean_line(ui::text(result, "title"), 300);
    let time = chrono::DateTime::parse_from_rfc3339(ui::text(result, "createdAt"))
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    Some(json!({
        "id": id,
        "title": if title.is_empty() { "Untitled Memory" } else { &title },
        "content": kit::clip(&parts.join("\n\n"), MAX_CONTENT),
        "url": result["metadata"]["url"].as_str().and_then(tezbar_port_kit::web::safe_link),
        "time": time,
        "match": result["score"].as_f64().filter(|s| *s > 0.0).map(|s| format!("{:.0}%", s * 100.0)),
    }))
}

fn memory_actions(view: &mut View, memory: &Value, details: bool) -> Vec<String> {
    let id = &memory["id"];
    let mut actions = vec![];
    if details {
        actions.push(view.act("View Details", "details", id.clone()));
    }
    let copy = view.act("Copy Content", "copy", id.clone());
    view.shortcut(&copy, "c", true);
    actions.push(copy);
    if let Some(url) = memory["url"].as_str() {
        actions.push(view.act("Open URL", "open", url));
    }
    actions.push(view.act("Remove Memory", "remove", id.clone()));
    actions
}

fn memories(state: &mut Value) -> Value {
    let mut view = View::default();
    let results = state["results"].clone();
    if let Some(memory) = kit::list(&results).iter().find(|r| r["id"] == state["open"]) {
        let title = ui::text(memory, "title");
        let mut text = format!("# {}\n\n{}\n\n---\n\nCreated {}", ui::escape_markdown(title), ui::escape_markdown(ui::text(memory, "content")), ui::text(memory, "time"));
        if let Some(found) = memory["match"].as_str() {
            text += &format!(" · match {found}");
        }
        if let Some(url) = memory["url"].as_str() {
            text += &format!("\n\n{}", ui::escape_markdown(url));
        }
        let actions = memory_actions(&mut view, memory, false);
        let back = view.hook("back", Value::Null);
        let root = ui::node("Detail", json!({"markdown": text, "navigationTitle": title, "actionIds": actions, "backActionId": back}), vec![]);
        return kit::show(view, state, title, root);
    }
    let mut rows: Vec<Value> = kit::list(&results)
        .iter()
        .map(|memory| {
            let actions = memory_actions(&mut view, memory, true);
            let preview = kit::clip(&ui::clean_line(ui::text(memory, "content"), 600), 160);
            let mut row = ui::list_item(ui::text(memory, "id"), ui::text(memory, "title"), &preview, None, actions);
            let accessories: Vec<Value> = ["time", "match"].iter().filter_map(|k| memory[*k].as_str()).filter(|t| !t.is_empty()).map(|t| json!({"text": t})).collect();
            row["props"]["accessories"] = json!(accessories);
            row
        })
        .collect();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    if rows.is_empty() {
        let search = ui::text(state, "search");
        let (title, body) = match state["problem"].as_str() {
            Some(problem) => ("Could not search your memories", problem.to_owned()),
            None if search.is_empty() => ("Search your memories", "Type what you want to find.".to_owned()),
            None => ("No memories found", format!("Nothing matches \"{}\".", kit::clip(search, 100))),
        };
        rows.push(ui::empty("List.EmptyView", title, &body, std::slice::from_ref(&refresh)));
    }
    let list = state["projects"].clone();
    let mut options = vec![(String::new(), "All Projects".to_owned())];
    options.extend(kit::list(&list).iter().map(|p| (p[1].as_str().unwrap_or_default().to_owned(), p[0].as_str().unwrap_or_default().to_owned())));
    let filter = ui::text(state, "filter").to_owned();
    let picker = kit::dropdown(&mut view, "Project", &filter, "filter", &[("Projects", options)]);
    let props = json!({
        "searchBarPlaceholder": "Search your memories",
        "searchBarAccessory": picker,
        "__hasServerSearch": true,
        "filtering": false,
        "actionIds": [refresh],
    });
    kit::show(view, state, "Search Memories", ui::node("List", props, rows))
}

// ---- Search Projects

async fn manage(verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "new" => {
            state["form"] = json!(state["form"].as_u64().unwrap_or(0) + 1);
            return Ok(project_form(state));
        }
        "create" => {
            let name = ui::clean_line(kit::field(payload, &format!("name-{}", state["form"])), 200);
            if name.is_empty() {
                return Ok(kit::notice("Enter a name first"));
            }
            if let Err(trouble) = call(payload, Request::post(format!("{API}/v3/projects"), json!({"name": name}))).await {
                return Ok(kit::notice(&format!("Not created. {}", trouble.text)));
            }
            return Ok(kit::with_notice(project_list(payload, state).await, "Project created", true));
        }
        _ => {}
    }
    Ok(project_list(payload, state).await)
}

fn project_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let create = view.send("Create Project", "create", Value::Null);
    let back = view.hook("back", Value::Null);
    let field = json!({"id": format!("name-{}", state["form"]), "title": "Name", "placeholder": "Project name", "value": ""});
    let props = json!({"navigationTitle": "Create Project", "actionIds": [create], "backActionId": back});
    let root = ui::node("Form", props, vec![ui::node("Form.TextField", field, vec![])]);
    kit::show(view, state, "Create Project", root)
}

async fn project_list(payload: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let (create, refresh) = (view.act("Create Project", "new", Value::Null), view.act("Refresh", "refresh", Value::Null));
    let actions = vec![create, refresh];
    let rows = match projects(payload).await {
        Err(trouble) if trouble.key => return key_screen(state, true),
        Err(trouble) => vec![ui::empty("List.EmptyView", "Could not load your projects", &trouble.text, &actions[1..])],
        Ok(list) if kit::list(&list).is_empty() => vec![ui::empty("List.EmptyView", "No projects yet", "Create one to group your memories.", &actions)],
        Ok(list) => kit::list(&list)
            .iter()
            .enumerate()
            .map(|(i, p)| ui::list_item(&format!("project-{i}"), p[0].as_str().unwrap_or_default(), p[2].as_str().unwrap_or_default(), None, actions.clone()))
            .collect(),
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your projects", "actionIds": actions}), rows);
    kit::show(view, state, "Search Projects", root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_read_in_every_known_form() {
        let found = memory(&json!({
            "documentId": "a/b", "title": "  Заметка 👋 ", "score": 0.876, "createdAt": "2026-01-02T03:04:05Z",
            "chunks": ["one", {"content": "two"}, {"text": "three"}, {"other": 1}, ""],
            "metadata": {"url": "https://example.com/x"},
        }))
        .unwrap();
        assert_eq!(found["title"], "Заметка 👋");
        assert_eq!(found["content"], "one\n\ntwo\n\nthree");
        assert_eq!(found["match"], "88%");
        assert_eq!(found["url"], "https://example.com/x");
    }

    #[test]
    fn odd_results_are_safe() {
        assert!(memory(&json!({"title": "no id"})).is_none());
        let found = memory(&json!({"documentId": "x", "metadata": {"url": "javascript:alert(1)"}, "chunks": ["я".repeat(100_000)]})).unwrap();
        assert_eq!(found["title"], "Untitled Memory");
        assert!(found["url"].is_null() && found["match"].is_null());
        assert!(ui::text(&found, "content").len() <= MAX_CONTENT + 3);
    }
}
