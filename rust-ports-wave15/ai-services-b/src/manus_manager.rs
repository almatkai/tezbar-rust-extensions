//! Manus Manager: recent tasks with deletion, and a form that starts a new task.
use crate::{
    kit::{self, Panel},
    manus_api as api,
};
use reqwest::Method;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::{self, Request},
};

const PROFILES: [(&str, &str); 3] =
    [("manus-1.6", "manus-1.6"), ("manus-1.6-lite", "manus-1.6-lite"), ("manus-1.6-max", "manus-1.6-max")];
const MODES: [(&str, &str); 3] = [("adaptive", "Auto"), ("chat", "Chat"), ("agent", "Agent")];

/// The first option is the default.
fn known(options: &[(&'static str, &'static str)], value: &str) -> &'static str {
    options.iter().find(|(v, _)| *v == value).or(options.first()).map_or("", |(v, _)| v)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => ("start".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:search-text-changed" if command == "recent-tasks" => ("typed".to_owned(), Value::Null),
        "extension:load-more" if command == "recent-tasks" => ("more".to_owned(), Value::Null),
        _ => return Ok(sdk::unchanged()),
    };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    if let Some(screen) = api::no_key(payload, state) {
        return Ok(screen);
    }
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "open" => ui::open_url(ctx, text).await,
        "copy" => ui::copy_text(ctx, text, "Task URL copied").await,
        _ if command == "create-task" => create(ctx, &verb, payload, state).await,
        _ => recent(ctx, &verb, text, payload, state).await,
    }
}

async fn recent(ctx: &ExtensionContext, verb: &str, id: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "start" | "typed" => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 500));
            if verb == "typed" {
                // A newer search cancels this one while it waits.
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            api::load(payload, state, true, false).await;
        }
        "status" => {
            state["status"] = json!(kit::field(payload, "value"));
            api::load(payload, state, true, false).await;
        }
        "refresh" => api::load(payload, state, true, false).await,
        "more" if state["after"].is_string() => api::load(payload, state, true, true).await,
        "more" => return Ok(sdk::unchanged()),
        "delete" => {
            let Some(task) = kit::list(&state["tasks"]).iter().find(|t| t["id"] == id) else {
                return Ok(recent_view(state));
            };
            let address = format!("{}/{}", api::TASKS, kit::segment(id)?);
            let body = format!("\"{}\" is deleted from your Manus account. This cannot be undone.", kit::clip(ui::text(task, "title"), 200));
            if !kit::confirm(ctx, "Delete this task?", &body, "Delete Task").await? {
                return Ok(sdk::unchanged());
            }
            api::call(payload, Request::new(Method::DELETE, address)).await.map_err(|reason| format!("Not deleted. {reason}"))?;
            if let Some(tasks) = state["tasks"].as_array_mut() {
                tasks.retain(|t| t["id"] != id);
            }
            return Ok(kit::with_notice(recent_view(state), "Task deleted", true));
        }
        _ => {}
    }
    Ok(recent_view(state))
}

fn recent_view(state: &mut Value) -> Value {
    api::view(state, "Recent Tasks", &[], |view, item, task| {
        let id = ui::text(task, "id");
        if task["status"] == "failed" {
            let error = ui::text(task, "error");
            item["props"]["subtitle"] = json!(if error.is_empty() { "Failed" } else { error });
        }
        let credits = kit::number(&task["credits"]).map(|n| format!("{n} credits")).unwrap_or_default();
        kit::accessories(item, &[&credits, api::status_title(task), ui::text(task, "updated")]);
        let url = api::task_url(id);
        vec![
            view.act("Open in Browser", "open", url.as_str()),
            view.act("Copy Task URL", "copy", url),
            view.act("Delete Task", "delete", id),
            view.act("Refresh", "refresh", Value::Null),
        ]
    })
}

async fn create(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        // "Try Again" after a missing key arrives here before anything was loaded.
        _ if state["profile"].is_null() => {
            let stored = sdk::read_store(ctx, "choices").await.unwrap_or_default();
            state["profile"] = json!(known(&PROFILES, ui::text(&stored, "agentProfile")));
            state["mode"] = json!(known(&MODES, ui::text(&stored, "mode")));
        }
        "new" => {
            state["form"] = json!(kit::size(&state["form"], 0) + 1);
            state["created"] = Value::Null;
        }
        "create" => {
            let prompt = kit::field(payload, &prompt_id(state)).trim().to_owned();
            if prompt.is_empty() {
                return Err("Describe the task first".into());
            }
            let profile = known(&PROFILES, kit::field(payload, "agentProfile"));
            let mode = known(&MODES, kit::field(payload, "mode"));
            // The API calls the mode `taskMode` and silently ignores any other name.
            let body = json!({"prompt": prompt, "agentProfile": profile, "taskMode": mode});
            let reply = api::call(payload, Request::post(api::TASKS, body)).await.map_err(|reason| format!("Task not created. {reason}"))?;
            let id = ui::text(&reply, "task_id");
            let url = web::safe_link(ui::text(&reply, "task_url")).or_else(|| (!id.is_empty()).then(|| api::task_url(id)));
            state["profile"] = json!(profile);
            state["mode"] = json!(mode);
            state["created"] = json!({"url": url, "prompt": kit::clip(&prompt, 2000)});
            // The task exists; losing the remembered choice is no reason to report a failure.
            let _ = sdk::update_store(ctx, "choices", move |store| {
                store["agentProfile"] = json!(profile);
                store["mode"] = json!(mode);
                Ok(())
            })
            .await;
            return Ok(kit::with_notice(created_view(state), "Task created", true));
        }
        _ => {}
    }
    Ok(if state["created"].is_object() { created_view(state) } else { form(state) })
}

/// Each cleared form has a new field id: the app keeps typed text by id.
fn prompt_id(state: &Value) -> String {
    format!("prompt-{}", kit::size(&state["form"], 0))
}

fn form(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = vec![view.send("Create Task", "create", Value::Null)];
    let pick = |id: &str, title: &str, value: &Value, options: &[(&str, &str)]| {
        let items = options.iter().map(|(v, t)| ui::node("Form.Dropdown.Item", json!({"value": v, "title": t}), vec![])).collect();
        ui::node("Form.Dropdown", json!({"id": id, "title": title, "defaultValue": value}), items)
    };
    let prompt = json!({"id": prompt_id(state), "title": "Instructions", "placeholder": "What should Manus do?"});
    let fields = vec![
        ui::node("Form.TextArea", prompt, vec![]),
        pick("agentProfile", "Agent", &state["profile"], &PROFILES),
        pick("mode", "Mode", &state["mode"], &MODES),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Create Task", "actionIds": actions}), fields);
    kit::show(view, state, "Create Task", root)
}

fn created_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    if let Some(url) = state["created"]["url"].as_str() {
        actions.push(view.act("Open in Browser", "open", url));
        actions.push(view.act("Copy Task URL", "copy", url));
    }
    actions.push(view.act("Create Another Task", "new", Value::Null));
    let markdown = format!("# Manus is working on it\n\n> {}", ui::escape_markdown(ui::text(&state["created"], "prompt")).replace('\n', "\n> "));
    let root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions}), vec![]);
    kit::show(view, state, "Create Task", root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_choices_fall_back_to_the_default() {
        assert_eq!(known(&PROFILES, "manus-1.6-max"), "manus-1.6-max");
        assert_eq!(known(&PROFILES, "manus-0.1"), "manus-1.6");
        assert_eq!(known(&MODES, ""), "adaptive");
    }
}
