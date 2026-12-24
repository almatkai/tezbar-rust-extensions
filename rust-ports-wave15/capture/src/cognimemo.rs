//! Adds texts to CogniMemo and searches them. The service replaced its first API (projects and
//! documents) with memory banks, so a project of the extension is a bank here.
use crate::shared::{self, Failure, ACTION, REFRESH, RUN, SEARCH};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, node, View};
use tezbar_port_kit::web::Request;
use tokio::task::JoinSet;

const API: &str = "https://api.cognimemo.com/v1/me/banks";
const KEYS: &str = "https://app.cognimemo.com/integrations";
/// Where memories without a project go.
const NO_PROJECT: &str = "default";
/// "All projects" asks each bank on its own, so only the most recently used ones.
const SEARCHED_BANKS: usize = 10;
const SHOWN: usize = 50;
const STORE: &str = "add-memory";

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let route = if op == ACTION { ui::route(state, payload) } else { None };
    if let Some((verb, data)) = &route {
        if let Some(reply) = shared::common(ctx, verb, data).await {
            return reply;
        }
    }
    let adding = command == "add-memory";
    let title = if adding { "Add Memory" } else { "Search Memories" };
    let key = match shared::key(payload, "apiKey", "CogniMemo API key") {
        Ok(key) => key,
        Err(problem) => {
            *state = json!({});
            let text = format!("{problem}\n\nCogniMemo creates keys on its Integrations page.");
            return Ok(shared::setup(state, title, &text, Some(KEYS)));
        }
    };
    let verb = route.as_ref().map(|(verb, _)| verb.as_str());
    if adding {
        return match (op, verb) {
            (ACTION, Some("add")) => add(ctx, payload, state, &key).await,
            (ACTION, None) => Ok(sdk::unchanged()),
            (REFRESH, _) if state["ready"] == true => Ok(sdk::unchanged()),
            (RUN | REFRESH | ACTION, _) => add_form(ctx, state, &key).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    match (op, verb) {
        (RUN, _) => open_search(state, &key).await,
        (ACTION, Some("bank")) => {
            state["bank"] = json!(shared::changed(payload));
            search(state, &key).await
        }
        (ACTION, Some("show")) => {
            state["open"] = route.map(|(_, data)| data).unwrap_or_default();
            Ok(draw(state))
        }
        (ACTION, Some("back")) => {
            state["open"] = Value::Null;
            Ok(draw(state))
        }
        (ACTION, Some(_)) => refresh(state, &key).await,
        (REFRESH, _) if state["open"].is_null() => refresh(state, &key).await,
        (SEARCH, _) => {
            state["query"] = json!(ui::bounded(ui::text(payload, "searchText").trim(), 1000));
            state["open"] = Value::Null;
            if state["query"] != "" {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            refresh(state, &key).await
        }
        _ => Ok(sdk::unchanged()),
    }
}

// ---------------------------------------------------------------- service

fn explain(mut failure: Failure) -> Failure {
    if failure.status == 401 {
        failure.text = "CogniMemo did not accept your API key. Check it in the extension settings, or create a new one on its Integrations page.".into();
    }
    failure
}

/// The user's banks as {id, name}, the most recently used first.
async fn banks(key: &str) -> Result<Vec<Value>, String> {
    let answer = shared::fetch(Request::get(API).bearer(key), "CogniMemo", &[key]).await.map_err(explain)?;
    let found = answer["banks"].as_array().ok_or("CogniMemo sent an answer that could not be read. Try again later.")?;
    let mut found: Vec<&Value> = found.iter().filter(|bank| !ui::text(bank, "bank_id").is_empty()).collect();
    found.sort_by_key(|bank| std::cmp::Reverse(shared::instant(ui::text(bank, "last_write_at"))));
    let slim = |bank: &Value| {
        let id = ui::text(bank, "bank_id");
        let name = ui::clean_line(ui::text(bank, "name"), 100);
        json!({"id": id, "name": if name.is_empty() { id.to_owned() } else { name }})
    };
    Ok(found.into_iter().take(500).map(slim).collect())
}

fn memories(bank: &str, tail: &str) -> String {
    format!("{API}/{}/memories{tail}", sdk::encode_component(bank))
}

async fn recall(key: String, bank: String, query: String) -> Result<Vec<Value>, Failure> {
    let request = Request::post(memories(&bank, "/recall"), json!({"query": query})).bearer(&key).timeout(15);
    let answer = shared::fetch(request, "CogniMemo", &[&key]).await.map_err(explain)?;
    Ok(shared::list(&answer["results"]).iter().filter_map(|result| slim(result, &bank)).collect())
}

fn slim(result: &Value, bank: &str) -> Option<Value> {
    let text = ui::bounded(ui::text(result, "text"), 40_000);
    if text.trim().is_empty() {
        return None;
    }
    let meta = &result["metadata"];
    let first_line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    let title = [ui::text(meta, "title"), first_line].into_iter().find(|t| !t.trim().is_empty()).unwrap_or_default();
    let when = ["mentioned_at", "occurred_start", "created_at"].iter().find_map(|name| shared::instant(ui::text(result, name)));
    Some(json!({
        "title": shared::shorten(title, 120),
        "text": text,
        "url": ui::text(meta, "url"),
        "when": when.map(|at| at.to_rfc3339()),
        "score": result["scores"]["final"].as_f64(),
        "bank": bank,
    }))
}

// ---------------------------------------------------------------- search

async fn open_search(state: &mut Value, key: &str) -> CoreResult {
    *state = json!({"query": "", "bank": "", "results": []});
    refresh(state, key).await
}

/// Loads what is missing: the banks once, then the results of the current search.
async fn refresh(state: &mut Value, key: &str) -> CoreResult {
    if state["banks"].is_null() {
        match banks(key).await {
            Ok(found) => state["banks"] = json!(found),
            Err(text) => return Ok(shared::failed(state, "Search Memories", &text, false)),
        }
    }
    search(state, key).await
}

async fn search(state: &mut Value, key: &str) -> CoreResult {
    let query = ui::text(state, "query").to_owned();
    state["results"] = json!([]);
    state["error"] = Value::Null;
    if query.is_empty() {
        return Ok(draw(state));
    }
    let chosen = ui::text(state, "bank").to_owned();
    let asked: Vec<String> = if chosen.is_empty() {
        shared::list(&state["banks"]).iter().take(SEARCHED_BANKS).map(|bank| ui::text(bank, "id").to_owned()).collect()
    } else {
        vec![chosen]
    };
    let mut running = JoinSet::new();
    for bank in asked {
        running.spawn(recall(key.to_owned(), bank, query.clone()));
    }
    let (mut found, mut problem) = (vec![], None);
    while let Some(answer) = running.join_next().await {
        match answer {
            Ok(Ok(results)) => found.extend(results),
            Ok(Err(failure)) => problem = Some(failure.text),
            Err(_) => problem = Some("A search was interrupted. Refresh to try again.".into()),
        }
    }
    found.sort_by(|a, b| b["score"].as_f64().unwrap_or(-1.0).total_cmp(&a["score"].as_f64().unwrap_or(-1.0)));
    found.truncate(SHOWN);
    state["error"] = json!(problem);
    state["results"] = json!(found);
    Ok(draw(state))
}

fn draw(state: &mut Value) -> Value {
    let now = Utc::now();
    let open = state["open"].as_u64().and_then(|index| state["results"].get(index as usize)).cloned();
    if let Some(memory) = open {
        return show_memory(state, &memory);
    }
    let mut view = View::default();
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    let problem = state["error"].as_str();
    let results = shared::list(&state["results"]);
    for (index, memory) in results.iter().enumerate() {
        rows.push(row(&mut view, index, memory, &refresh, now));
    }
    if rows.is_empty() {
        let (title, text) = match problem {
            Some(problem) => ("The search did not work", problem),
            None if ui::text(state, "query").is_empty() => ("Search your memories", "Type what you are looking for."),
            None => ("Nothing found", "Try other words or another project."),
        };
        let ids = [refresh, view.action("Open Settings", "settings", Value::Null)];
        rows.push(ui::empty("List.EmptyView", title, text, &ids));
    } else if let Some(problem) = problem {
        rows.push(ui::list_item("problem", "Some projects could not be searched", problem, None, vec![refresh]));
    }
    let banks: Vec<(&str, &str)> = std::iter::once(("", "All Projects"))
        .chain(shared::list(&state["banks"]).iter().map(|bank| (ui::text(bank, "id"), ui::text(bank, "name"))))
        .collect();
    let mut root = node(
        "List",
        json!({"searchBarPlaceholder": "Search your memories", "__hasServerSearch": true, "filtering": false}),
        rows,
    );
    root["props"]["searchBarAccessory"] = view.dropdown("Project", ui::text(state, "bank"), "bank", banks.into_iter());
    view.finish(state, "Search Memories", root)
}

fn row(view: &mut View, index: usize, memory: &Value, refresh: &str, now: DateTime<Utc>) -> Value {
    let (text, url) = (ui::text(memory, "text"), ui::text(memory, "url"));
    let mut ids = vec![view.action("View Details", "show", index as u64), view.action("Copy Content", "copy", text)];
    if !url.is_empty() {
        ids.push(view.action("Open Link", "open", url));
    }
    ids.push(refresh.to_owned());
    let mut row = ui::list_item(&format!("m{index}"), ui::text(memory, "title"), &shared::shorten(text, 100), None, ids);
    row["props"]["icon"] = json!(if url.is_empty() { "Document" } else { "Link" });
    let mut marks = vec![];
    if let Some(at) = shared::instant(ui::text(memory, "when")) {
        let format = if (now - at).num_days().abs() < 300 { "%b %-d" } else { "%b %-d, %Y" };
        marks.push(json!({"text": at.format(format).to_string()}));
    }
    if let Some(score) = percent(memory) {
        marks.push(json!({"text": score}));
    }
    row["props"]["accessories"] = json!(marks);
    row
}

fn percent(memory: &Value) -> Option<String> {
    let score = memory["score"].as_f64().filter(|score| (0.0..=1.0).contains(score))?;
    Some(format!("{:.0}%", score * 100.0))
}

fn show_memory(state: &mut Value, memory: &Value) -> Value {
    let (text, url) = (ui::text(memory, "text"), ui::text(memory, "url"));
    let mut view = View::default();
    view.action("Copy Content", "copy", text);
    if !url.is_empty() {
        view.action("Open Link", "open", url);
    }
    let back = view.action("Back to Results", "back", Value::Null);
    let when = shared::instant(ui::text(memory, "when")).map(|at| at.format("%b %-d, %Y, %H:%M UTC").to_string());
    let rows = [
        shared::label("Date", &when.unwrap_or_default()),
        shared::label("Relevance", &percent(memory).unwrap_or_default()),
        shared::label("Project", ui::text(memory, "bank")),
        shared::label("Link", url),
    ];
    let markdown = format!("# {}\n\n{}", ui::escape_markdown(ui::text(memory, "title")), ui::escape_markdown(text));
    let mut root = shared::detail(markdown, rows.into_iter().flatten().collect());
    root["props"]["backActionId"] = json!(back);
    view.finish(state, "Memory", root)
}

// ---------------------------------------------------------------- adding

async fn add_form(ctx: &ExtensionContext, state: &mut Value, key: &str) -> CoreResult {
    *state = json!({});
    let banks = match banks(key).await {
        Ok(found) => found,
        Err(text) => return Ok(shared::failed(state, "Add Memory", &text, false)),
    };
    let last = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let mut choices = shared::options([("", "No Project")]);
    choices.extend(
        banks
            .iter()
            .map(|bank| (ui::text(bank, "id").to_owned(), ui::text(bank, "name").to_owned()))
            .filter(|(id, _)| id != NO_PROJECT),
    );
    let last = Some(ui::text(&last, "project")).filter(|id| choices.iter().any(|(known, _)| known == id)).unwrap_or_default();
    let mut view = View::default();
    view.submit("Add Memory", "add", Value::Null);
    let content = shared::input("Form.TextArea", "content", "Content", "", "A thought, a fact or a link");
    let fields = vec![shared::required(content), shared::choice("project", "Project", last, None, &choices)];
    state["ready"] = json!(true);
    Ok(view.finish(state, "Add Memory", node("Form", json!({}), fields)))
}

async fn add(ctx: &ExtensionContext, payload: &Value, state: &mut Value, key: &str) -> CoreResult {
    let content = shared::typed(payload, "content");
    if content.is_empty() {
        return Err("Write something to remember first".into());
    }
    let project = shared::typed(payload, "project");
    let bank = if project.is_empty() { NO_PROJECT } else { &project };
    let request = Request::post(memories(bank, ""), json!({"items": [{"content": content}], "async": true})).bearer(key);
    let answer =
        shared::fetch(request, "CogniMemo", &[key]).await.map_err(explain).map_err(|failure| failure.notice())?;
    if answer["success"] != true {
        let reason = shared::reason(&answer, &[key]).unwrap_or_else(|| "It gave no reason.".into());
        return Err(format!("CogniMemo did not save the memory. {reason}"));
    }
    // Only a convenience for the next time; the memory is saved.
    let _ = sdk::update_store(ctx, STORE, move |saved| {
        saved["project"] = json!(project);
        Ok(())
    })
    .await;
    *state = json!({"ready": true});
    let text = "# Memory added\n\nCogniMemo still processes it. It can take a moment until a search finds it.";
    Ok(shared::done(state, "Memory added", text, &[("Add Another", "again", Value::Null)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_get_a_title_and_survive_missing_parts() {
        let found = slim(&json!({"text": "\n Первая строка \nвторая", "mentioned_at": "bad", "scores": {"final": 0.5}}), "b").unwrap();
        assert_eq!((&found["title"], &found["when"], percent(&found)), (&json!("Первая строка"), &Value::Null, Some("50%".into())));
        let titled = slim(&json!({"text": "x", "metadata": {"title": "T", "url": "https://e.com"}}), "b").unwrap();
        assert_eq!((&titled["title"], &titled["url"], percent(&titled)), (&json!("T"), &json!("https://e.com"), None));
        assert_eq!(slim(&json!({"text": "  "}), "b"), None);
        assert_eq!(slim(&json!({}), "b"), None);
    }

    #[test]
    fn a_bank_name_cannot_change_the_address() {
        assert_eq!(memories("a/../b?x", ""), "https://api.cognimemo.com/v1/me/banks/a%2F..%2Fb%3Fx/memories");
    }
}
