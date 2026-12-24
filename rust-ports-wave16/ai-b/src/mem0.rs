//! Mem0: store text as memories, list them, and search them.
use crate::{
    kit::{self, Panel},
    task::{self, Fault, Page, Phase, Run},
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const SERVICE: &str = "https://api.mem0.ai";
const PAGE: usize = 50;
/// A view has a size limit, and nobody reads further. The search finds the rest.
const MAX_ROWS: usize = 400;
/// Mem0 usually needs a few seconds to take a text in.
const PATIENCE: usize = 60;

#[derive(Clone)]
struct Account {
    key: String,
    user: String,
}

impl Account {
    fn of(payload: &Value) -> Result<Self, String> {
        let user = kit::preference(payload, "defaultUserId");
        Ok(Self { key: kit::key(payload, "mem0ApiKey", "Mem0 API key")?, user: if user.is_empty() { "raycast".into() } else { user } })
    }

    async fn call(&self, path: &str, body: Option<Value>) -> Result<Value, Fault> {
        let url = format!("{SERVICE}{path}");
        let request = match body {
            Some(body) => Request::post(url, body),
            None => Request::get(url),
        };
        let reply = request.header("Authorization", format!("Token {}", self.key)).timeout(25).send().await?;
        if reply.status == 401 {
            return Err(Fault::key("Mem0 rejected the API key. Check it in the extension settings."));
        }
        Ok(kit::read(reply, &self.key)?)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let Some((verb, data)) = task::step(op, payload, state) else { return Ok(sdk::unchanged()) };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Create an API key at app.mem0.ai in Settings, API Keys, and paste it into the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "mem0ApiKey", "Mem0 API key", hint) {
        return Ok(screen);
    }
    match command {
        "add-memories" => add(ctx, &verb, &data, payload, state).await,
        "get-memories" => browse(ctx, &verb, &data, payload, state).await,
        _ => search(ctx, &verb, payload, state).await,
    }
}

// ---- Add

async fn add(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "start" | "read" => {
            task::forget(payload);
            // An empty clipboard is a screen of its own, not a failure.
            state["text"] = json!(kit::clipboard(ctx, kit::MAX_TEXT).await.unwrap_or_default());
        }
        "write" => {
            task::forget(payload);
            state["editing"] = json!(true);
        }
        "cancel" => state["editing"] = json!(false),
        "submit" => {
            state["text"] = json!(task::typed(payload, "text", "Type the text to remember first")?);
            state["editing"] = json!(false);
            store(ctx, payload, state)?;
        }
        "store" => store(ctx, payload, state)?,
        "stop" => {
            task::common(ctx, payload, "stop").await?;
        }
        "copy-text" => return ui::copy_text(ctx, ui::text(state, "text"), "Text copied").await,
        "copy-memory" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Memory copied").await,
        // While a form is open or nothing runs, there is nothing to update.
        "search" | "more" => return Ok(sdk::unchanged()),
        "draw" if task::run(payload).is_none() || state["editing"] == true => return Ok(sdk::unchanged()),
        _ => {}
    }
    Ok(if state["editing"] == true { editor(state) } else { added(state, task::run(payload).as_deref()) })
}

fn store(ctx: &ExtensionContext, payload: &Value, state: &Value) -> Result<(), String> {
    let (account, text) = (Account::of(payload)?, ui::text(state, "text").trim().to_owned());
    if text.is_empty() {
        return Err("There is no text to add".into());
    }
    task::start(ctx, payload, move |_, run| remember(run, account, text)).map(|_| ())
}

fn editor(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = [view.send("Save to Mem0", "submit"), view.act("Cancel", "cancel", Value::Null)];
    let props = json!({"navigationTitle": "Edit Text", "actionIds": actions, "backActionId": actions[1]});
    let field = json!({"id": "text", "title": "Memory Text", "placeholder": "What should Mem0 remember?", "required": true, "defaultValue": state["text"]});
    let root = ui::node("Form", props, vec![ui::node("Form.TextArea", field, vec![])]);
    kit::show(view, state, "Edit Text", root)
}

fn added(state: &mut Value, run: Option<&Run>) -> Value {
    let mut view = View::default();
    let text = ui::text(state, "text").to_owned();
    let now = run.map(|r| r.snapshot());
    let phase = now.as_ref().map(|n| n.phase.clone());
    let working = phase == Some(Phase::Working);
    if text.trim().is_empty() {
        let ids = [view.act("Write Text", "write", Value::Null), view.act("Read Clipboard Again", "read", Value::Null)];
        let empty = ui::empty("List.EmptyView", "There is no text on the clipboard", "Copy some text first, or write it here", &ids);
        let root = ui::node("List", json!({"actionIds": ids}), vec![empty]);
        return kit::show(view, state, "Add Text Snippet", root);
    }
    let mut ids = match phase {
        None => vec![view.act("Add to Mem0", "store", Value::Null)],
        Some(Phase::Working) => vec![view.act("Stop Waiting", "stop", Value::Null)],
        Some(_) => vec![],
    };
    if !working {
        ids.push(view.act("Edit Text", "write", Value::Null));
        ids.push(view.act("Use Clipboard Text", "read", Value::Null));
    }
    ids.push(view.act("Copy Text", "copy-text", Value::Null));
    let mut original = ui::list_item("text", &ui::clean_line(&text, 200), "", None, ids);
    kit::panel(&mut original, &kit::plain(&kit::clip(&text, 20_000)), vec![]);
    let notice = |title: &str, body: &str, ids: Vec<String>| {
        let mut row = ui::list_item("status", title, "", None, ids);
        kit::panel(&mut row, &format!("**{}**\n\n{}", ui::escape_markdown(title), ui::escape_markdown(body)), vec![]);
        row
    };
    let retry = || vec![("Try Again", "store"), ("Open Settings", "settings")];
    let mut found: Vec<Value> = vec![];
    match phase {
        None => {}
        Some(Phase::Working) => {
            let stop = view.act("Stop Waiting", "stop", Value::Null);
            found.push(notice("Mem0 is reading the text…", "This usually takes a few seconds.", vec![stop]));
        }
        Some(Phase::Failed(fault)) => {
            let mut ways = retry();
            if fault.key {
                ways.reverse();
            }
            let ids = ways.into_iter().map(|(title, verb)| view.act(title, verb, Value::Null)).collect();
            found.push(notice("The text could not be stored", &fault.text, ids));
        }
        Some(Phase::Stopped) => {
            let ids = vec![view.act("Edit Text", "write", Value::Null)];
            found.push(notice("Stopped waiting", "The text may already be with Mem0. Check with Get Text Snippet before you add it again.", ids));
        }
        Some(Phase::Done) => {
            let extra = now.map(|n| n.extra).unwrap_or_default();
            let memories = kit::list(&extra["memories"]);
            for (i, memory) in memories.iter().take(100).enumerate() {
                let text = ui::text(memory, "memory");
                let copy = view.act("Copy Memory", "copy-memory", text);
                let mut row = ui::list_item(&format!("memory-{i}"), &ui::clean_line(text, 200), "", Some(ui::text(memory, "event")), vec![copy]);
                kit::panel(&mut row, &kit::plain(text), vec![]);
                found.push(row);
            }
            if memories.is_empty() {
                let ids = vec![view.act("Edit Text", "write", Value::Null)];
                let (title, body) = if extra["pending"] == true {
                    ("Mem0 is still working on it", "The text was accepted. Its memories will appear in Get Text Snippet.")
                } else {
                    ("Nothing new to remember", "Mem0 accepted the text but found no new memory in it.")
                };
                found.push(notice(title, body, ids));
            }
        }
    }
    let mut children = vec![ui::section("Original Text", vec![original])];
    if !found.is_empty() {
        // The result is what the user waits for, so it comes first.
        children.insert(0, ui::section("Extracted Memories", found));
    }
    let root = ui::node("List", json!({"navigationTitle": "Add Text Snippet", "isShowingDetail": true, "isLoading": working}), children);
    kit::show(view, state, "Add Text Snippet", root)
}

async fn remember(run: Arc<Run>, account: Account, text: String) -> Result<(), Fault> {
    let body = json!({"messages": [{"role": "user", "content": text}], "user_id": account.user});
    let reply = account.call("/v3/memories/add/", Some(body)).await?;
    let event = ui::text(&reply, "event_id").to_owned();
    let direct = memories(&reply["results"]);
    if event.is_empty() || !direct.is_empty() {
        if !reply["results"].is_array() {
            return Err("Mem0 sent an answer Tezbar could not read.".into());
        }
        run.add("memories", direct);
        return Ok(());
    }
    let path = format!("/v1/event/{}/", sdk::encode_component(&event));
    for _ in 0..PATIENCE {
        tokio::time::sleep(Duration::from_millis(if cfg!(feature = "fixture-network") { 20 } else { 1000 })).await;
        // The text is stored already. A failed look must not suggest to send it again.
        let Ok(state) = account.call(&path, None).await else { continue };
        match ui::text(&state, "status") {
            "SUCCEEDED" => {
                run.add("memories", memories(&state["results"]));
                return Ok(());
            }
            "FAILED" => {
                let said = kit::said(&state, &account.key);
                return Err(if said.is_empty() { "Mem0 could not process this text.".into() } else { format!("Mem0 could not process this text: {said}").into() });
            }
            _ => {}
        }
    }
    run.add("pending", true);
    Ok(())
}

/// `{memory, event}` of every result. Older and newer answers put the text at different places.
fn memories(results: &Value) -> Vec<Value> {
    let one = |result: &Value| {
        let text = [&result["memory"], &result["data"]["memory"]].iter().find_map(|t| t.as_str()).unwrap_or_default().trim();
        (!text.is_empty()).then(|| json!({"memory": kit::clip(text, 5000), "event": ui::clean_line(ui::text(result, "event"), 40)}))
    };
    kit::list(results).iter().filter_map(one).collect()
}

// ---- Get

async fn browse(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "start" | "refresh" => {
            let loaded = page(payload, 1).await;
            *state = json!({});
            match loaded {
                Ok((rows, total, more)) => *state = json!({"rows": rows, "total": total, "page": 1, "more": more}),
                Err(fault) => return Ok(kit::trouble(state, "Get Text Snippet", "Your memories could not be loaded", &fault.text)),
            }
        }
        "more" if state["more"] == true => {
            let next = state["page"].as_u64().unwrap_or(1) + 1;
            let (rows, total, more) = page(payload, next).await.map_err(|fault| fault.text)?;
            let all = state["rows"].as_array_mut().ok_or("Refresh the list first")?;
            // A memory added in the meantime moves the others to the next page.
            let new: Vec<Value> = rows.into_iter().filter(|row| !all.iter().any(|old| old["id"] == row["id"])).collect();
            all.extend(new);
            let full = all.len() >= MAX_ROWS;
            state["total"] = json!(total);
            state["page"] = json!(next);
            state["more"] = json!(more && !full);
        }
        "copy-memory" => return copy_memory(ctx, state, data).await,
        _ => return Ok(sdk::unchanged()),
    }
    Ok(browser(state))
}

async fn copy_memory(ctx: &ExtensionContext, state: &Value, id: &Value) -> CoreResult {
    let row = kit::list(&state["rows"]).iter().find(|row| row["id"] == *id).ok_or("Refresh the list and try again")?;
    ui::copy_text(ctx, ui::text(row, "memory"), "Memory copied").await
}

async fn page(payload: &Value, number: u64) -> Result<(Vec<Value>, u64, bool), Fault> {
    let account = Account::of(payload)?;
    let filter = json!({"filters": {"user_id": account.user}});
    let reply = account.call(&format!("/v3/memories/?page={number}&page_size={PAGE}"), Some(filter)).await?;
    let results = reply["results"].as_array().ok_or("Mem0 sent an answer Tezbar could not read.")?;
    let one = |memory: &Value| {
        let categories: Vec<&str> = kit::list(&memory["categories"]).iter().filter_map(Value::as_str).collect();
        json!({
            "id": ui::text(memory, "id"),
            "memory": kit::clip(ui::text(memory, "memory"), 5000),
            "agent": ui::clean_line(ui::text(memory, "agent_id"), 100),
            "created": local_time(ui::text(memory, "created_at")),
            "categories": ui::clean_line(&categories.join(", "), 200),
        })
    };
    let rows: Vec<Value> = results.iter().map(one).filter(|row| row["id"] != "" && row["memory"] != "").collect();
    let total = reply["count"].as_u64().unwrap_or(rows.len() as u64);
    Ok((rows, total, reply["next"].is_string()))
}

fn local_time(raw: &str) -> String {
    let time = chrono::DateTime::parse_from_rfc3339(raw.trim());
    time.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

fn browser(state: &mut Value) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let rows = kit::list(&state["rows"]);
    let one = |memory: &Value| {
        let text = ui::text(memory, "memory");
        let copy = view.act("Copy Memory", "copy-memory", memory["id"].clone());
        let mut row = ui::list_item(ui::text(memory, "id"), &ui::clean_line(text, 200), ui::text(memory, "agent"), Some(ui::text(memory, "created")), vec![copy, refresh.clone(), settings.clone()]);
        // The app looks for typed words in the title and the keywords.
        row["props"]["keywords"] = json!(text.split_whitespace().take(100).collect::<Vec<_>>());
        let known = [("Created", "created"), ("Agent", "agent"), ("Categories", "categories")];
        let labels = known.iter().filter(|(_, key)| memory[*key] != "").map(|(title, key)| kit::label("List.Item.Detail", title, ui::text(memory, key)));
        kit::panel(&mut row, &kit::plain(&kit::clip(text, 2000)), labels.collect());
        row
    };
    let mut children: Vec<Value> = rows.iter().map(one).collect();
    let actions = [refresh, settings];
    if children.is_empty() {
        children.push(ui::empty("List.EmptyView", "No memories yet", "Add some with Add Text Snippet. Memories belong to the user ID in the extension settings.", &actions));
    }
    let props = json!({
        "navigationTitle": format!("Memories ({} total)", state["total"].as_u64().unwrap_or(0)),
        "searchBarPlaceholder": "Filter the loaded memories",
        "isShowingDetail": true,
        "actionIds": actions,
        "pagination": {"hasMore": state["more"] == true, "pageSize": PAGE},
    });
    kit::show(view, state, "Get Text Snippet", ui::node("List", props, children))
}

// ---- Search

async fn search(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(reply) = task::common(ctx, payload, verb).await? {
        return Ok(reply);
    }
    match verb {
        "edit" => {
            task::forget(payload);
            state["text"] = json!("");
        }
        "submit" => {
            state["text"] = json!(task::typed(payload, "query", "Type what to search for first")?.trim());
            look(ctx, payload, state)?;
        }
        "again" => look(ctx, payload, state)?,
        _ => {}
    }
    let Some(run) = task::run(payload) else {
        let field = json!({"id": "query", "title": "Search Query", "placeholder": "What are you looking for?", "line": true});
        return task::ask_form(state, "Search Text Snippet", "Search Memories", field, vec![]);
    };
    let mut rows = vec![kit::label("Detail", "Search", &ui::clean_line(ui::text(state, "text"), 500))];
    if let Some(count) = run.snapshot().extra["count"].as_u64() {
        rows.push(kit::label("Detail", "Found", &count.to_string()));
    }
    let shape = Page {
        title: "Search Results",
        waiting: "Searching your memories…",
        failed: "No search results",
        copy: "Copy Results",
        paste: "Paste Results",
        edit: "New Search",
        plain: true,
        rows,
        ..Page::default()
    };
    Ok(task::page(state, &run, shape))
}

fn look(ctx: &ExtensionContext, payload: &Value, state: &Value) -> Result<(), String> {
    let (account, query) = (Account::of(payload)?, ui::text(state, "text").to_owned());
    task::start(ctx, payload, move |_, run| find(run, account, query)).map(|_| ())
}

async fn find(run: Arc<Run>, account: Account, query: String) -> Result<(), Fault> {
    let body = json!({"query": query, "filters": {"user_id": account.user}});
    let reply = account.call("/v3/memories/search/", Some(body)).await?;
    if !reply["results"].is_array() {
        return Err("Mem0 sent an answer Tezbar could not read.".into());
    }
    let found = memories(&reply["results"]);
    if found.is_empty() {
        return Err("No memory matches this search.".into());
    }
    run.add("count", found.len());
    run.append(&found.iter().map(|m| ui::text(m, "memory")).collect::<Vec<_>>().join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memories_are_found_in_both_shapes() {
        let found = memories(&json!([
            {"memory": " Любит чай 👋 ", "event": "ADD"},
            {"data": {"memory": "Runs"}, "event": "UPDATE"},
            {"message": "queued", "status": "PENDING"},
            7,
        ]));
        assert_eq!(found, [json!({"memory": "Любит чай 👋", "event": "ADD"}), json!({"memory": "Runs", "event": "UPDATE"})]);
        assert!(memories(&json!(null)).is_empty());
    }

    #[test]
    fn times_are_local_or_absent() {
        assert_eq!(local_time("2026-01-02T03:04:05.123456-08:00").len(), 16);
        assert_eq!(local_time("soon"), "");
    }

    #[test]
    fn a_long_list_fits_into_a_view() {
        let row = |i: usize| json!({"id": i.to_string(), "memory": "я ".repeat(1600), "agent": "", "created": "", "categories": ""});
        let mut state = json!({"rows": (0..MAX_ROWS + PAGE).map(row).collect::<Vec<_>>(), "total": 9000, "more": false});
        let size = browser(&mut state).to_string().len();
        assert!(size < 2 * 1024 * 1024, "{size}");
    }
}