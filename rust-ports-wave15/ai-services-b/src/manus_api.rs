//! What both Manus extensions share: the task list of the Manus API, version 1.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult};
use tezbar_port_kit::{
    ui::{self, View},
    web::{self, Request},
};

pub const TASKS: &str = "https://api.manus.ai/v1/tasks";
pub const STATUSES: [(&str, &str); 5] =
    [("all", "All"), ("pending", "Pending"), ("running", "Running"), ("completed", "Completed"), ("failed", "Failed")];
const PAGE: usize = 20;
/// Older tasks are found with the search.
const MAX_ROWS: usize = 500;

pub fn no_key(payload: &Value, state: &mut Value) -> Option<Value> {
    let hint = "Create a key in Manus under Settings, Integrations, API, and add it in the extension settings.";
    kit::missing(payload, state, "Manus", &[("apiKey", "API key")], hint)
}

pub async fn call(payload: &Value, request: Request) -> CoreResult {
    let key = kit::preference(payload, "apiKey");
    let reply = request.header("API_KEY", key.as_str()).timeout(20).send().await?;
    if matches!(reply.status, 401 | 403) {
        return Err("Manus rejected the API key. Check it in the extension settings.".into());
    }
    kit::read(reply, &[&key])
}

pub fn task_url(id: &str) -> String {
    format!("https://manus.im/app/{}", sdk::encode_component(id))
}

/// Only what the lists show; a task can carry its whole output.
fn trim(task: &Value) -> Option<Value> {
    let id = task["id"].as_str().filter(|id| !id.is_empty())?;
    let info = &task["metadata"];
    let title = [ui::text(info, "task_title"), ui::text(task, "instructions")]
        .iter()
        .map(|t| ui::clean_line(t, 300))
        .find(|t| !t.is_empty())
        .unwrap_or_else(|| id.to_owned());
    Some(json!({
        "id": id,
        "title": title,
        "status": ui::clean_line(ui::text(task, "status"), 40),
        "updated": kit::local_time(&task["updated_at"]),
        "error": ui::clean_line(ui::text(task, "error"), 300),
        "credits": kit::number(&task["credit_usage"]),
        "url": web::safe_link(ui::text(info, "task_url")),
    }))
}

/// Loads the first page into `state["tasks"]`, or with `more` adds the next one.
pub async fn load(payload: &Value, state: &mut Value, newest_first: bool, more: bool) {
    if !more {
        state["tasks"] = json!([]);
        state["after"] = Value::Null;
    }
    let mut url = format!("{TASKS}?limit={PAGE}");
    if newest_first {
        url += "&order=desc&orderBy=updated_at";
    }
    for (name, value) in [("query", ui::text(state, "query")), ("after", ui::text(state, "after"))] {
        if !value.is_empty() {
            url += &format!("&{name}={}", sdk::encode_component(value));
        }
    }
    let status = ui::text(state, "status");
    if STATUSES.iter().skip(1).any(|(known, _)| *known == status) {
        url += &format!("&status={status}");
    }
    let reply = call(payload, Request::get(url)).await;
    let page = reply.and_then(|r| match r["data"].as_array() {
        Some(tasks) => Ok((tasks.iter().filter_map(trim).collect::<Vec<_>>(), r.clone())),
        // An account without tasks can answer without the field.
        None if r.is_object() && r["data"].is_null() => Ok((vec![], r)),
        None => Err("Manus sent an answer Tezbar could not read".into()),
    });
    match page {
        Ok((found, reply)) => {
            state["problem"] = Value::Null;
            let mut all = kit::list(&state["tasks"]).to_vec();
            let before = all.len();
            for task in found {
                if all.len() < MAX_ROWS && !all.iter().any(|t| t["id"] == task["id"]) {
                    all.push(task);
                }
            }
            let next = ui::text(&reply, "last_id");
            // A page that brings nothing new would be asked for again and again.
            let goes_on = reply["has_more"] == true && !next.is_empty() && all.len() > before && all.len() < MAX_ROWS;
            state["after"] = if goes_on { json!(next) } else { Value::Null };
            state["tasks"] = json!(all);
        }
        Err(reason) => state["problem"] = json!(reason),
    }
}

/// The list in the state. `row` completes each task row and returns its actions.
pub fn view(state: &mut Value, title: &str, extra: &[(&str, &str)], row: impl Fn(&mut View, &mut Value, &Value) -> Vec<String>) -> Value {
    let mut view = View::default();
    let tasks = state["tasks"].clone();
    let mut rows = vec![];
    for task in kit::list(&tasks) {
        let mut item = ui::list_item(ui::text(task, "id"), ui::text(task, "title"), "", None, vec![]);
        let actions = row(&mut view, &mut item, task);
        item["props"]["actionIds"] = json!(actions);
        rows.push(item);
    }
    let mut common: Vec<String> = extra.iter().map(|(title, verb)| view.act(title, verb, Value::Null)).collect();
    common.push(view.act("Refresh", "refresh", Value::Null));
    if rows.is_empty() {
        let filtered = !ui::text(state, "query").is_empty() || !matches!(ui::text(state, "status"), "" | "all");
        let (headline, body) = match state["problem"].as_str() {
            Some(problem) => {
                common.push(view.act("Open Settings", "settings", Value::Null));
                ("Could not load your tasks", problem.to_owned())
            }
            None if filtered => ("No tasks found", "Try other words or another status.".to_owned()),
            None => ("No tasks yet", "Tasks you start in Manus appear here.".to_owned()),
        };
        rows.push(ui::empty("List.EmptyView", headline, &body, &common));
    }
    let status = ui::text(state, "status").to_owned();
    let options = STATUSES.iter().map(|(value, title)| ((*value).to_owned(), (*title).to_owned())).collect();
    let picker = kit::dropdown(&mut view, "Status", if status.is_empty() { "all" } else { &status }, "status", &[("Status", options)]);
    let props = json!({
        "searchBarPlaceholder": "Search your tasks",
        "searchBarAccessory": picker,
        "__hasServerSearch": true,
        "filtering": false,
        "actionIds": common,
        "pagination": {"hasMore": state["after"].is_string(), "pageSize": PAGE},
    });
    let failed = state["problem"].as_str().filter(|_| !kit::list(&state["tasks"]).is_empty()).map(str::to_owned);
    let reply = kit::show(view, state, title, ui::node("List", props, rows));
    match failed {
        Some(problem) => kit::with_notice(reply, &problem, false),
        None => reply,
    }
}

pub fn status_title(task: &Value) -> &str {
    let status = ui::text(task, "status");
    STATUSES.iter().find(|(known, _)| *known == status).map_or(status, |(_, title)| title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_get_a_title_from_what_is_there() {
        let titled = trim(&json!({"id": "a", "metadata": {"task_title": " Отчёт 👋 ", "task_url": "javascript:x"}, "updated_at": "1767323045"})).unwrap();
        assert_eq!(titled["title"], "Отчёт 👋");
        assert!(titled["url"].is_null() && titled["updated"].is_string());
        assert_eq!(trim(&json!({"id": "a", "instructions": "Do\nit"})).unwrap()["title"], "Do it");
        assert_eq!(trim(&json!({"id": "a", "metadata": null})).unwrap()["title"], "a");
        assert!(trim(&json!({"metadata": {}})).is_none());
    }
}
