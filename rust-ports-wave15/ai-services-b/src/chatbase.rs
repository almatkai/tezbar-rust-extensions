//! Chatbase: agents, their conversations and the messages of a conversation.
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{
    ui::{self, View},
    web::Request,
};

const API: &str = "https://www.chatbase.co/api/v1";
const DETAIL: &str = "List.Item.Detail";
const PAGE: usize = 20;
const MAX_CONVERSATIONS: usize = 200;
const MAX_MESSAGES: usize = 200;
/// The whole view may have 2 MB, and every row carries its own text.
const MAX_TEXT: usize = 4000;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({});
            ("refresh".to_owned(), Value::Null)
        }
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:load-more" => ("more".to_owned(), Value::Null),
        _ => return Ok(sdk::unchanged()),
    };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "settings" => return kit::settings(ctx).await,
        "copy" => return ui::copy_text(ctx, text, "Copied").await,
        _ => {}
    }
    let hint = "Copy a key from the workspace settings of Chatbase, under API Keys, and add it in the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "Chatbase", &[("api_key", "API key")], hint) {
        return Ok(screen);
    }
    match verb.as_str() {
        "refresh" if state["agent"].is_object() => load_conversations(payload, state, false).await,
        "refresh" => return load_agents(payload, state).await,
        "conversations" => {
            let Some(agent) = kit::list(&state["agents"]).iter().find(|a| a["id"] == text) else {
                return Ok(draw(state));
            };
            state["agent"] = json!({"id": agent["id"], "name": agent["name"]});
            load_conversations(payload, state, false).await;
        }
        "more" if state["agent"].is_object() && state["open"].is_null() && state["next"].is_u64() => {
            load_conversations(payload, state, true).await;
        }
        "more" => return Ok(sdk::unchanged()),
        "messages" => state["open"] = data,
        "back" if !state["open"].is_null() => state["open"] = Value::Null,
        "back" => {
            state["agent"] = Value::Null;
            // Opened after a failure, there is nothing to go back to yet.
            if !state["agents"].is_array() {
                return load_agents(payload, state).await;
            }
        }
        _ => {}
    }
    Ok(draw(state))
}

fn draw(state: &mut Value) -> Value {
    let open = kit::list(&state["conversations"]).iter().find(|c| !state["open"].is_null() && c["id"] == state["open"]).cloned();
    match open {
        Some(conversation) => messages_view(state, &conversation),
        None if state["agent"].is_object() => conversations_view(state),
        None => agents_view(state),
    }
}

async fn get(payload: &Value, path: &str) -> CoreResult {
    let key = kit::preference(payload, "api_key");
    kit::call(Request::get(format!("{API}/{path}")).bearer(&key).header("Accept", "application/json"), &[&key]).await
}

// ---- Agents

async fn load_agents(payload: &Value, state: &mut Value) -> CoreResult {
    let agents = get(payload, "get-chatbots").await.and_then(|reply| {
        let found = &reply["chatbots"];
        if let Some(error) = found["error"].as_str().filter(|e| !e.is_empty()) {
            return Err(ui::clean_line(error, 300));
        }
        let list = found["data"].as_array().or_else(|| found.as_array()).ok_or("Chatbase sent an answer Tezbar could not read")?;
        Ok(json!(list.iter().filter(|a| !ui::text(a, "id").is_empty()).take(300).collect::<Vec<_>>()))
    });
    Ok(match agents {
        Ok(agents) => {
            state["agents"] = agents;
            agents_view(state)
        }
        Err(reason) => kit::trouble(state, "Search Agents", "Could not load your agents", &reason, false),
    })
}

fn bytes(size: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let step = units.iter().enumerate().skip(1).take_while(|(i, _)| size >= 1024f64.powi(*i as i32)).last().map_or(0, |(i, _)| i);
    format!("{:.0} {}", size / 1024f64.powi(step as i32), units[step])
}

fn agent_facts(agent: &Value) -> Vec<Value> {
    let mut rows = vec![];
    let mut add = |title: &str, text: String| {
        if !text.is_empty() {
            rows.push(kit::label(DETAIL, title, &ui::clean_line(&text, 300)));
        }
    };
    add("Agent ID", ui::text(agent, "id").to_owned());
    add("Size", kit::number(&agent["size"]).map(bytes).unwrap_or_default());
    add("Model", ui::text(agent, "model").to_owned());
    add("Temperature", kit::number(&agent["temp"]).map(|n| n.to_string()).unwrap_or_default());
    add("Last trained", kit::local_time(&agent["last_trained_at"]).unwrap_or_else(|| "Never".into()));
    add("Visibility", ui::text(agent, "visibility").to_owned());
    if let (Some(count), Some(seconds)) = (kit::number(&agent["ip_limit"]), kit::number(&agent["ip_limit_timeframe"])) {
        add("Rate limit", format!("{count} messages every {seconds} seconds"));
    }
    rows
}

fn agents_view(state: &mut Value) -> Value {
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let agents = state["agents"].clone();
    let mut rows = vec![];
    for agent in kit::list(&agents) {
        let id = ui::text(agent, "id");
        let name = ui::clean_line(ui::text(agent, "name"), 200);
        let actions = vec![view.act("Show Conversations", "conversations", id), view.act("Copy Agent ID", "copy", id), refresh.clone()];
        let trained = kit::local_time(&agent["last_trained_at"]);
        let mut row = ui::list_item(id, if name.is_empty() { "Unnamed Agent" } else { &name }, "", trained.as_deref(), actions);
        let instructions = ui::text(agent, "instructions").trim();
        let body = if instructions.is_empty() { "No instructions." } else { instructions };
        let markdown = format!("## Instructions\n\n{}", ui::escape_markdown(&kit::clip(body, MAX_TEXT)));
        kit::panel(&mut row, &markdown, agent_facts(agent));
        rows.push(row);
    }
    let any = !rows.is_empty();
    if !any {
        rows.push(ui::empty("List.EmptyView", "No agents yet", "Agents you create in Chatbase appear here.", std::slice::from_ref(&refresh)));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search your agents", "isShowingDetail": any, "actionIds": [refresh]}), rows);
    kit::show(view, state, "Search Agents", root)
}

// ---- Conversations

fn trim(conversation: &Value) -> Option<Value> {
    let id = ui::text(conversation, "id");
    let messages: Vec<Value> = kit::list(&conversation["messages"])
        .iter()
        .filter(|m| !ui::text(m, "content").trim().is_empty())
        .take(MAX_MESSAGES)
        .map(|m| json!({"role": ui::text(m, "role"), "content": kit::clip(ui::text(m, "content"), MAX_TEXT)}))
        .collect();
    (!id.is_empty()).then(|| json!({"id": id, "source": ui::clean_line(ui::text(conversation, "source"), 60), "messages": messages}))
}

/// The first page, or with `more` the next one. A failure is kept in `state["problem"]`.
async fn load_conversations(payload: &Value, state: &mut Value, more: bool) {
    let page = if more { kit::size(&state["next"], 1) } else { 1 };
    if !more {
        state["conversations"] = json!([]);
        state["next"] = Value::Null;
        state["open"] = Value::Null;
    }
    let agent = sdk::encode_component(ui::text(&state["agent"], "id"));
    let reply = get(payload, &format!("get-conversations?chatbotId={agent}&size={PAGE}&page={page}")).await;
    let found = reply.and_then(|r| r["data"].as_array().cloned().ok_or_else(|| "Chatbase sent an answer Tezbar could not read".to_owned()));
    match found {
        Ok(found) => {
            state["problem"] = Value::Null;
            let mut all = kit::list(&state["conversations"]).to_vec();
            for conversation in found.iter().filter_map(trim) {
                if all.len() < MAX_CONVERSATIONS && !all.iter().any(|c| c["id"] == conversation["id"]) {
                    all.push(conversation);
                }
            }
            let goes_on = found.len() >= PAGE && all.len() < MAX_CONVERSATIONS;
            state["next"] = if goes_on { json!(page + 1) } else { Value::Null };
            state["conversations"] = json!(all);
        }
        Err(reason) => state["problem"] = json!(reason),
    }
}

/// What a message shows. An agent answers in Markdown, a visitor writes plain text.
fn message_markdown(message: &Value) -> String {
    let text = ui::text(message, "content");
    if message["role"] == "assistant" {
        kit::answer_markdown(text)
    } else {
        format!("> {}", ui::escape_markdown(text).replace('\n', "\n> "))
    }
}

fn speaker(message: &Value) -> &'static str {
    if message["role"] == "assistant" { "Agent" } else { "Visitor" }
}

fn conversations_view(state: &mut Value) -> Value {
    let name = ui::text(&state["agent"], "name").to_owned();
    let title = format!("{} · Conversations", ui::clean_line(&name, 100));
    let conversations = state["conversations"].clone();
    let problem = state["problem"].as_str().map(str::to_owned);
    if let Some(reason) = problem.as_ref().filter(|_| kit::list(&conversations).is_empty()) {
        return kit::trouble(state, &title, "Could not load the conversations", reason, true);
    }
    let mut view = View::default();
    let refresh = view.act("Refresh", "refresh", Value::Null);
    let mut rows = vec![];
    for (index, conversation) in kit::list(&conversations).iter().enumerate() {
        let messages = kit::list(&conversation["messages"]);
        let last = messages.last().map(|m| ui::clean_line(ui::text(m, "content"), 200)).unwrap_or_default();
        let id = ui::text(conversation, "id");
        let actions = vec![view.act("Show Messages", "messages", id), view.act("Copy Conversation ID", "copy", id), refresh.clone()];
        let heading = if last.is_empty() { format!("Conversation {}", index + 1) } else { last };
        let mut row = ui::list_item(id, &heading, "", None, actions);
        kit::accessories(&mut row, &[ui::text(conversation, "source"), &kit::plural(messages.len(), "message")]);
        let text = messages.iter().map(message_markdown).collect::<Vec<_>>().join("\n\n");
        kit::panel(&mut row, &kit::clip(&text, MAX_TEXT), vec![]);
        rows.push(row);
    }
    let any = !rows.is_empty();
    if !any {
        rows.push(ui::empty("List.EmptyView", "No conversations yet", "Chats with this agent appear here.", std::slice::from_ref(&refresh)));
    }
    let props = json!({
        "navigationTitle": title,
        "searchBarPlaceholder": "Search loaded conversations",
        "isShowingDetail": any,
        "actionIds": [refresh],
        "backActionId": view.hook("back", Value::Null),
        "pagination": {"hasMore": state["next"].is_u64(), "pageSize": PAGE},
    });
    let reply = kit::show(view, state, &title, ui::node("List", props, rows));
    match problem {
        Some(reason) => kit::with_notice(reply, &reason, false),
        None => reply,
    }
}

fn messages_view(state: &mut Value, conversation: &Value) -> Value {
    let mut view = View::default();
    let back = view.hook("back", Value::Null);
    let mut rows = vec![];
    for (index, message) in kit::list(&conversation["messages"]).iter().enumerate() {
        let text = ui::text(message, "content");
        let copy = view.act("Copy Message", "copy", text);
        let mut row = ui::list_item(&format!("message-{index}"), &ui::clean_line(text, 200), "", Some(speaker(message)), vec![copy]);
        kit::panel(&mut row, &format!("**{}**\n\n{}", speaker(message), message_markdown(message)), vec![]);
        rows.push(row);
    }
    let any = !rows.is_empty();
    if !any {
        rows.push(ui::empty("List.EmptyView", "No messages", "This conversation is empty.", &[]));
    }
    let props = json!({"navigationTitle": "Messages", "searchBarPlaceholder": "Search messages", "isShowingDetail": any, "backActionId": back});
    kit::show(view, state, "Messages", ui::node("List", props, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_readable() {
        for (size, text) in [(0.0, "0 B"), (1023.0, "1023 B"), (1024.0, "1 KB"), (5.0 * 1024.0 * 1024.0, "5 MB"), (1e30, "909494701772928256 TB")] {
            assert_eq!(bytes(size), text);
        }
    }

    #[test]
    fn long_and_odd_conversations_are_bounded() {
        let messages: Vec<Value> = (0..300).map(|_| json!({"role": "user", "content": "я".repeat(10_000)})).collect();
        let kept = trim(&json!({"id": "a", "messages": messages})).unwrap();
        assert_eq!(kit::list(&kept["messages"]).len(), MAX_MESSAGES);
        assert!(kept.to_string().len() < MAX_MESSAGES * (MAX_TEXT + 100));
        assert!(trim(&json!({"messages": []})).is_none());
        assert_eq!(trim(&json!({"id": "a", "messages": [{"role": 1}, null]})).unwrap()["messages"], json!([]));
    }

    #[test]
    fn a_visitor_cannot_format_but_an_agent_can() {
        assert_eq!(message_markdown(&json!({"role": "user", "content": "**a**\nb"})), "> \\*\\*a\\*\\*\n> b");
        assert_eq!(message_markdown(&json!({"role": "assistant", "content": "**a** ![x](y)"})), "**a** !\\[x](y)");
    }
}
