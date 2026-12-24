//! Manus: search the tasks of an account and open them.
use crate::{
    kit::{self, Panel},
    manus_api as api,
};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => ("start".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:search-text-changed" => ("typed".to_owned(), Value::Null),
        "extension:load-more" => ("more".to_owned(), Value::Null),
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
        "open" => return ui::open_url(ctx, text).await,
        "copy" => return ui::copy_text(ctx, text, "Task ID copied").await,
        "start" | "typed" => {
            state["query"] = json!(ui::clean_line(ui::text(payload, "searchText"), 500));
            if verb == "typed" {
                // A newer search cancels this one while it waits.
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            api::load(payload, state, false, false).await;
        }
        "status" => {
            state["status"] = json!(kit::field(payload, "value"));
            api::load(payload, state, false, false).await;
        }
        "refresh" => api::load(payload, state, false, false).await,
        "more" if state["after"].is_string() => api::load(payload, state, false, true).await,
        "more" => return Ok(sdk::unchanged()),
        _ => {}
    }
    Ok(api::view(state, "Search Tasks", &[], row))
}

fn row(view: &mut View, item: &mut Value, task: &Value) -> Vec<String> {
    item["props"]["subtitle"] = json!(ui::text(task, "updated"));
    kit::accessories(item, &[api::status_title(task)]);
    let mut actions = vec![];
    if let Some(url) = task["url"].as_str() {
        actions.push(view.act("Open in Browser", "open", url));
    }
    actions.push(view.act("Copy ID", "copy", ui::text(task, "id")));
    actions.push(view.act("Refresh", "refresh", Value::Null));
    actions
}
