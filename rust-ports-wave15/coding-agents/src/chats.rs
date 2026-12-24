//! Saved conversations with a model, shared by Command Code AI and Hermes Agent.
//!
//! The search bar of an open conversation is where messages are typed; the newest is on top.
use crate::{
    commandcode_ai, hermes_agent,
    kit::{self, Panel},
    stream::{self, Phase, Snapshot},
};
use serde_json::{json, Value};
use std::collections::HashSet;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "conversations";
const UNREADABLE: &str = "The saved conversations could not be read";
const MAX_CHATS: usize = 50;
const MAX_TURNS: usize = 100;
const MAX_BYTES: usize = 3 * 1024 * 1024;
const MAX_MESSAGE: usize = 100_000;
/// What is sent along with a new message.
const CONTEXT_TURNS: usize = 30;
const CONTEXT_BYTES: usize = 200_000;
const PAGE: usize = 25;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Service {
    CommandCode,
    Hermes,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Service::CommandCode => "Command Code",
            Service::Hermes => "Hermes",
        }
    }

    fn default_model(self, payload: &Value) -> String {
        match self {
            Service::CommandCode => commandcode_ai::default_model(payload),
            Service::Hermes => kit::preference(payload, "modelName"),
        }
    }

    /// Something that has to be set before a question can be sent.
    async fn missing(self, payload: &Value) -> Option<(&'static str, &'static str)> {
        match self {
            Service::CommandCode => commandcode_ai::missing(payload).await,
            Service::Hermes => None,
        }
    }

    async fn ask(self, ctx: ExtensionContext, payload: Value, model: String, messages: Vec<Value>) -> Result<stream::Ask, String> {
        match self {
            Service::CommandCode => commandcode_ai::ask(&ctx, &payload, &model, messages).await,
            Service::Hermes => hermes_agent::ask(&payload, &model, messages).await,
        }
    }
}

fn chats(store: &Value) -> &[Value] {
    kit::list(&store["list"])
}

fn find<'a>(store: &'a Value, id: &str) -> Option<&'a Value> {
    chats(store).iter().find(|c| c["id"] == id)
}

fn turns(chat: &Value) -> &[Value] {
    kit::list(&chat["turns"])
}

fn chat_mut<'a>(store: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    store["list"].as_array_mut()?.iter_mut().find(|c| c["id"] == id)
}

fn turn_mut<'a>(store: &'a mut Value, chat: &str, turn: &str) -> Option<&'a mut Value> {
    chat_mut(store, chat)?["turns"].as_array_mut()?.iter_mut().find(|t| t["id"] == turn)
}

/// Drops the oldest turns and conversations beyond the limits, but never the conversation `keep`.
fn tidy(store: &mut Value, keep: &str) {
    let Some(all) = store["list"].as_array_mut() else { return };
    for turns in all.iter_mut().filter_map(|c| c["turns"].as_array_mut()) {
        let extra = turns.len().saturating_sub(MAX_TURNS);
        turns.drain(..extra);
    }
    let mut sizes: Vec<usize> = all.iter().map(|c| c.to_string().len()).collect();
    while all.len() > MAX_CHATS || sizes.iter().sum::<usize>() > MAX_BYTES {
        let Some(oldest) = all.iter().rposition(|c| c["id"] != keep) else { break };
        all.remove(oldest);
        sizes.remove(oldest);
    }
    if let ([chat], [size]) = (all.as_mut_slice(), sizes.as_mut_slice()) {
        if let Some(turns) = chat["turns"].as_array_mut() {
            while *size > MAX_BYTES && turns.len() > 1 {
                *size -= turns.remove(0).to_string().len();
            }
        }
    }
}

/// Adds a turn, at the end of a conversation or in place of one that is asked again.
fn put_turn(store: &mut Value, chat: &str, model: &str, turn: Value) {
    let title: String = ui::clean_line(ui::text(&turn, "asked"), 400).chars().take(60).collect();
    if !store["list"].is_array() {
        store["list"] = json!([]);
    }
    let Some(all) = store["list"].as_array_mut() else { return };
    let mut entry = match all.iter().position(|c| c["id"] == chat) {
        Some(at) => all.remove(at),
        None => json!({"id": chat, "title": title, "model": model, "turns": []}),
    };
    entry["at"] = json!(kit::now_ms());
    if let Some(turns) = entry["turns"].as_array_mut() {
        turns.retain(|t| t["id"] != turn["id"]);
        turns.push(turn);
    }
    all.insert(0, entry);
    tidy(store, chat);
}

/// The earlier turns that have an answer, and the new message, in the order they were written.
fn context(turns: &[Value], text: &str) -> Vec<Value> {
    let mut used = text.len();
    let mut kept: Vec<&Value> = turns
        .iter()
        .rev()
        .filter(|t| !ui::text(t, "asked").trim().is_empty() && !ui::text(t, "answer").trim().is_empty())
        .take(CONTEXT_TURNS)
        .take_while(|t| {
            used += ui::text(t, "asked").len() + ui::text(t, "answer").len();
            used <= CONTEXT_BYTES
        })
        .collect();
    kept.reverse();
    let mut messages = vec![];
    for turn in kept {
        messages.push(json!({"role": "user", "content": turn["asked"]}));
        messages.push(json!({"role": "assistant", "content": turn["answer"]}));
    }
    messages.push(json!({"role": "user", "content": text}));
    messages
}

fn record(store: &mut Value, chat: &str, turn: &str, last: &Snapshot) {
    if let Some(entry) = turn_mut(store, chat, turn) {
        entry["answer"] = json!(kit::clip(&last.text, MAX_MESSAGE));
        let (status, note) = match &last.phase {
            Phase::Stopped => ("stopped", None),
            Phase::Failed(reason) => ("failed", Some(reason.clone())),
            Phase::Working | Phase::Done => ("done", last.note.clone()),
        };
        entry["status"] = json!(status);
        entry["note"] = json!(note);
    }
}

async fn change(ctx: &ExtensionContext, edit: impl FnOnce(&mut Value) + Send + 'static) -> CoreResult {
    let changed = sdk::update_store(ctx, STORE, move |store| {
        edit(store);
        Ok(())
    });
    changed.await.map_err(|_| "The conversation could not be saved".into())
}

async fn load(ctx: &ExtensionContext) -> CoreResult {
    sdk::read_store(ctx, STORE).await.map_err(|_| UNREADABLE.into())
}

pub async fn handle(service: Service, ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let open = state["screen"] == "chat";
    match op {
        "extension:run-command" => start(service, ctx, payload, state).await,
        "extension:refresh-session" if open => chat_view(service, ctx, payload, state).await,
        "extension:load-more" if open => {
            state["shown"] = json!(shown(state) + PAGE);
            chat_view(service, ctx, payload, state).await
        }
        "extension:search-text-changed" if open => {
            let text = ui::text(payload, "searchText");
            if text.trim() != ui::text(state, "sent") {
                state["sent"] = json!("");
            }
            state["search"] = json!(kit::clip(text, MAX_MESSAGE));
            chat_view(service, ctx, payload, state).await
        }
        "extension:invoke-action" => act(service, ctx, payload, state).await,
        "extension:dispose-session" => {
            stream::close(payload).await;
            Ok(sdk::unchanged())
        }
        _ => Ok(sdk::unchanged()),
    }
}

fn shown(state: &Value) -> usize {
    state["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(PAGE)
}

async fn start(service: Service, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let active: HashSet<String> = stream::runs().values().filter(|r| r.working()).map(|r| r.id.clone()).collect();
    let opened = change(ctx, move |store| {
        // Left over when Tezbar was closed during an answer.
        for chat in store["list"].as_array_mut().into_iter().flatten() {
            for turn in chat["turns"].as_array_mut().into_iter().flatten() {
                if turn["status"] == "working" && !active.contains(ui::text(turn, "id")) {
                    turn["status"] = json!("interrupted");
                }
            }
        }
    });
    let Ok(store) = opened.await else {
        let mut view = View::default();
        let actions = vec![view.act("Refresh", "restart", Value::Null)];
        return Ok(kit::message(view, state, "Your conversations could not be opened", UNREADABLE, actions));
    };
    match service {
        Service::CommandCode => list_view(service, ctx, state).await,
        Service::Hermes => {
            let last = chats(&store).first().map(|c| ui::text(c, "id").to_owned()).unwrap_or_default();
            show_chat(state, &last);
            chat_view(service, ctx, payload, state).await
        }
    }
}

fn show_chat(state: &mut Value, id: &str) {
    state["screen"] = json!("chat");
    state["chat"] = json!(id);
    state["shown"] = json!(PAGE);
}

fn chosen(state: &Value, data: &Value) -> String {
    data.as_str().unwrap_or_else(|| ui::text(state, "chat")).to_owned()
}

async fn act(service: Service, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    if let Some(done) = kit::common(ctx, &verb, &data).await {
        return done;
    }
    match verb.as_str() {
        "restart" => start(service, ctx, payload, state).await,
        "open-chat" => {
            show_chat(state, data.as_str().unwrap_or_default());
            chat_view(service, ctx, payload, state).await
        }
        "new" if service == Service::Hermes => {
            show_chat(state, "");
            chat_view(service, ctx, payload, state).await
        }
        "new" => {
            show_chat(state, "");
            compose(service, ctx, payload, state).await
        }
        "compose" => compose(service, ctx, payload, state).await,
        "all" => list_view(service, ctx, state).await,
        "back" if state["screen"] == "compose" && !ui::text(state, "chat").is_empty() => {
            state["screen"] = json!("chat");
            chat_view(service, ctx, payload, state).await
        }
        "back" => list_view(service, ctx, state).await,
        "send" => {
            let draft = ui::text(state, "search").trim().to_owned();
            if draft.is_empty() || draft == ui::text(state, "sent") {
                return compose(service, ctx, payload, state).await;
            }
            post(service, ctx, payload, state, draft, None).await
        }
        "compose-send" => {
            let text = kit::field(payload, &format!("message-{}", state["form"])).trim().to_owned();
            if text.is_empty() {
                return Err("Type a message first".into());
            }
            let model = kit::field(payload, "model").trim();
            if !model.is_empty() {
                state["model"] = json!(model);
            }
            post(service, ctx, payload, state, text, None).await
        }
        "stop" => {
            if let Some(run) = stream::current(payload) {
                run.finish().await;
            }
            chat_view(service, ctx, payload, state).await
        }
        "retry" => {
            let store = load(ctx).await?;
            let chat = find(&store, ui::text(state, "chat")).cloned().unwrap_or_default();
            let asked = turns(&chat).iter().find(|t| t["id"] == data).map(|t| ui::text(t, "asked").to_owned());
            match asked {
                Some(asked) => post(service, ctx, payload, state, asked, data.as_str().map(str::to_owned)).await,
                None => chat_view(service, ctx, payload, state).await,
            }
        }
        "copy-answer" | "copy-question" | "copy-both" => {
            let store = load(ctx).await?;
            let chat = find(&store, ui::text(state, "chat")).cloned().unwrap_or_default();
            let turn = turns(&chat).iter().find(|t| t["id"] == data).ok_or("This message no longer exists")?;
            let text = match verb.as_str() {
                "copy-answer" => ui::text(turn, "answer").to_owned(),
                "copy-question" => ui::text(turn, "asked").to_owned(),
                _ => transcript(service, std::slice::from_ref(turn)),
            };
            ui::copy_text(ctx, &text, "Copied").await
        }
        "copy-chat" => {
            let store = load(ctx).await?;
            let chat = find(&store, &chosen(state, &data)).ok_or("This conversation no longer exists")?;
            ui::copy_text(ctx, &transcript(service, turns(chat)), "Conversation copied").await
        }
        "delete" | "delete-all" => delete(service, ctx, payload, state, (verb == "delete").then(|| chosen(state, &data))).await,
        _ => match state["screen"] == "chat" {
            true => chat_view(service, ctx, payload, state).await,
            false => list_view(service, ctx, state).await,
        },
    }
}

/// Deletes one conversation, or all of them.
async fn delete(service: Service, ctx: &ExtensionContext, payload: &Value, state: &mut Value, one: Option<String>) -> CoreResult {
    let store = load(ctx).await?;
    let (title, button) = match &one {
        Some(id) => {
            let name = find(&store, id).map(|c| ui::text(c, "title").to_owned()).ok_or("This conversation no longer exists")?;
            (format!("Delete \"{name}\"?"), "Delete")
        }
        None => (format!("Delete all {} conversations?", chats(&store).len()), "Delete All"),
    };
    if !kit::confirm(ctx, &title, "The messages are deleted from this computer and cannot be brought back.", button).await? {
        return Ok(sdk::unchanged());
    }
    if let Some(run) = stream::current(payload) {
        run.finish().await;
    }
    change(ctx, move |store| {
        if let Some(all) = store["list"].as_array_mut() {
            all.retain(|c| one.as_ref().is_some_and(|id| c["id"] != id.as_str()));
        }
    })
    .await?;
    Ok(kit::with_notice(list_view(service, ctx, state).await?, "Deleted", true))
}

fn transcript(service: Service, turns: &[Value]) -> String {
    let parts = turns.iter().map(|t| format!("You:\n{}\n\n{}:\n{}", ui::text(t, "asked").trim(), service.name(), ui::text(t, "answer").trim()));
    parts.collect::<Vec<_>>().join("\n\n")
}

async fn list_view(service: Service, ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = load(ctx).await?;
    state["screen"] = json!("list");
    state["search"] = json!("");
    let mut view = View::default();
    let new = view.act("New Conversation", "new", Value::Null);
    view.shortcut(&new, "n", false);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let now = kit::now_ms();
    let mut rows = vec![];
    for chat in chats(&store) {
        let id = ui::text(chat, "id");
        let actions = vec![
            view.act("Open Conversation", "open-chat", id),
            new.clone(),
            view.act("Copy Conversation", "copy-chat", id),
            view.danger("Delete Conversation", "delete", id),
            view.danger("Delete All Conversations", "delete-all", Value::Null),
            settings.clone(),
        ];
        let messages = turns(chat);
        let last = messages.last().map(|t| ui::clean_line(ui::text(t, "answer"), 160)).unwrap_or_default();
        let mut row = ui::list_item(id, &ui::clean_line(ui::text(chat, "title"), 200), &last, None, actions);
        row["props"]["icon"] = json!("Bubble");
        row["props"]["keywords"] = json!([ui::text(chat, "model")]);
        row["props"]["accessories"] = json!([
            {"text": ui::clean_line(ui::text(chat, "model"), 60)},
            {"text": kit::ago(chat["at"].as_i64().unwrap_or(now), now)},
        ]);
        rows.push(row);
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No conversations yet", &format!("Press Enter to ask {} something.", service.name()), &[new.clone(), settings.clone()]));
    }
    let props = json!({"navigationTitle": "Conversations", "searchBarPlaceholder": "Search conversations", "actionIds": [new, settings]});
    Ok(view.finish(state, "Conversations", ui::node("List", props, rows)))
}

/// A form for a longer message. Each one has a new field id: the app keeps typed text by id.
async fn compose(service: Service, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let number = state["form"].as_u64().unwrap_or(0) + 1;
    state["form"] = json!(number);
    let first = ui::text(state, "chat").is_empty();
    state["screen"] = json!("compose");
    let mut view = View::default();
    let send = view.send(&format!("Send to {}", service.name()), "compose-send", Value::Null);
    let back = view.hook("back", Value::Null);
    let mut fields = vec![ui::node(
        "Form.TextArea",
        json!({"id": format!("message-{number}"), "title": "Message", "placeholder": format!("Ask {} anything", service.name())}),
        vec![],
    )];
    if first && service == Service::CommandCode {
        let (models, problem) = commandcode_ai::model_choices(ctx, payload).await;
        fields.push(kit::choice("model", "Model", &service.default_model(payload), &models));
        if let Some(problem) = problem {
            fields.push(ui::node("Form.Description", json!({"text": problem}), vec![]));
        }
    }
    let title = if first { "New Conversation" } else { "New Message" };
    let props = json!({"navigationTitle": title, "actionIds": [send], "backActionId": back});
    Ok(view.finish(state, title, ui::node("Form", props, fields)))
}

/// Sends a message, or with `again` the same message once more.
async fn post(service: Service, ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: String, again: Option<String>) -> CoreResult {
    if text.len() > MAX_MESSAGE {
        return Err("This message is too long. Shorten it to about 100,000 characters.".into());
    }
    if stream::current(payload).is_some_and(|r| r.working()) {
        return Err(format!("{} is still answering. Wait, or stop it first.", service.name()));
    }
    if let Some((title, body)) = service.missing(payload).await {
        return Ok(kit::setup(state, title, body));
    }
    let store = load(ctx).await?;
    let known = find(&store, ui::text(state, "chat")).cloned();
    let chat = known.as_ref().map_or_else(kit::new_id, |c| ui::text(c, "id").to_owned());
    // Hermes always follows its settings; the other service keeps the model of a conversation.
    let picked = known.as_ref().unwrap_or(state);
    let model = match ui::text(picked, "model") {
        model if service == Service::CommandCode && !model.is_empty() => model.to_owned(),
        _ => service.default_model(payload),
    };
    let turn = again.unwrap_or_else(kit::new_id);
    let earlier: Vec<Value> = known.as_ref().map(turns).unwrap_or_default().iter().filter(|t| t["id"] != turn.as_str()).cloned().collect();
    let messages = context(&earlier, &text);
    let entry = json!({"id": turn, "asked": text, "answer": "", "status": "working"});
    let (own, used) = (chat.clone(), model.clone());
    change(ctx, move |store| put_turn(store, &own, &used, entry)).await?;
    let (own, answered) = (chat.clone(), turn.clone());
    let request = service.ask(ctx.clone(), payload.clone(), model, messages);
    stream::start(ctx, payload, &turn, request, move |ctx, last| async move {
        let saved = change(&ctx, move |store| record(store, &own, &answered, &last)).await;
        saved.err().map(|_| "This answer could not be saved.".to_owned())
    })?;
    if text == ui::text(state, "search").trim() {
        state["sent"] = json!(text);
    }
    state["model"] = json!("");
    show_chat(state, &chat);
    chat_view(service, ctx, payload, state).await
}

/// What a turn shows: its text, whether it is still arriving, and the line below it.
fn present(turn: &Value, now: Option<&Snapshot>) -> (String, bool, String) {
    if let Some(now) = now {
        return (now.text.clone(), now.phase == Phase::Working, stream::footnote(&now.phase, now.note.as_deref()));
    }
    let note = turn["note"].as_str();
    let below = match ui::text(turn, "status") {
        "stopped" => stream::footnote(&Phase::Stopped, None),
        "interrupted" => stream::footnote(&Phase::Done, Some("This answer was interrupted.")),
        _ => stream::footnote(&Phase::Done, note),
    };
    (ui::text(turn, "answer").to_owned(), turn["status"] == "working", below)
}

async fn chat_view(service: Service, ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let store = load(ctx).await?;
    let id = ui::text(state, "chat").to_owned();
    let empty = json!({"title": "New Conversation"});
    let chat = match find(&store, &id) {
        Some(chat) => chat,
        None if id.is_empty() => &empty,
        // Deleted in another window.
        None => return list_view(service, ctx, state).await,
    };
    let run = stream::current(payload);
    let working = run.as_ref().is_some_and(|r| r.working());
    let name = service.name();

    let mut view = View::default();
    let send = view.act(&format!("Send to {name}"), "send", Value::Null);
    let stop = working.then(|| view.act("Stop", "stop", Value::Null));
    let mut common = vec![view.act("Write a Longer Message", "compose", Value::Null)];
    let new = view.act("New Conversation", "new", Value::Null);
    view.shortcut(&new, "n", false);
    common.push(new);
    common.push(view.act("All Conversations", "all", Value::Null));
    if !id.is_empty() {
        common.push(view.act("Copy Conversation", "copy-chat", Value::Null));
        common.push(view.danger("Delete Conversation", "delete", Value::Null));
    }
    common.push(view.act("Open Settings", "settings", Value::Null));

    let all = turns(chat);
    let limit = shown(state).min(MAX_TURNS);
    let mut rows = vec![];
    for (i, turn) in all.iter().rev().take(limit).enumerate() {
        let key = &turn["id"];
        let now = run.as_ref().filter(|r| turn["id"] == r.id.as_str()).map(|r| r.snapshot());
        let (text, busy, below) = present(turn, now.as_ref());
        let incomplete = matches!(ui::text(turn, "status"), "failed" | "interrupted" | "stopped");
        let mut actions = vec![send.clone()];
        actions.extend(stop.clone());
        if !text.trim().is_empty() {
            actions.push(view.act("Copy Answer", "copy-answer", key.clone()));
        }
        actions.push(view.act("Copy Question", "copy-question", key.clone()));
        actions.push(view.act("Copy Question and Answer", "copy-both", key.clone()));
        // Only the last message can be asked again: later ones build on the others.
        if i == 0 && !working {
            actions.push(view.act("Ask Again", "retry", key.clone()));
        }
        actions.extend(common.iter().cloned());
        let asked = ui::text(turn, "asked");
        let answer = match busy && text.trim().is_empty() {
            true => format!("Waiting for {name}…"),
            false => stream::answer_markdown(&kit::clip(&text, if i == 0 { 200_000 } else { 8000 })),
        };
        let quoted = ui::escape_markdown(&kit::clip(asked, 2000)).replace('\n', "\n> ");
        let status = if busy { Some("Answering") } else { incomplete.then_some("Incomplete") };
        let mut row = ui::list_item(key.as_str().unwrap_or_default(), &ui::clean_line(asked, 200), "", status, actions);
        row["children"] = json!([kit::beside(&format!("> {quoted}\n\n{answer}{below}"), vec![])]);
        rows.push(row);
    }
    let any = !rows.is_empty();
    if !any {
        let mut idle = vec![send];
        idle.extend(common);
        rows.push(ui::empty("List.EmptyView", "Start a conversation", "Type a message above and press Enter.", &idle));
    }
    let title = match ui::text(chat, "model") {
        "" => ui::text(chat, "title").to_owned(),
        model => format!("{} · {model}", ui::text(chat, "title")),
    };
    let props = json!({
        "navigationTitle": title, "searchBarPlaceholder": format!("Message {name}"),
        "__hasServerSearch": true, "filtering": false, "isShowingDetail": any, "isLoading": working,
        "pagination": {"hasMore": all.len() > limit}, "backActionId": view.hook("back", Value::Null),
    });
    Ok(view.finish(state, &title, ui::node("List", props, rows)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_starts_a_conversation_and_moves_it_to_the_top() {
        let mut store = json!({});
        put_turn(&mut store, "a", "m", json!({"id": "1", "asked": "Привет 👋\nмир", "answer": ""}));
        put_turn(&mut store, "b", "m", json!({"id": "2", "asked": "x", "answer": "y"}));
        put_turn(&mut store, "a", "other", json!({"id": "1", "asked": "again", "answer": ""}));
        let ids: Vec<&str> = chats(&store).iter().map(|c| ui::text(c, "id")).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!((turns(&store["list"][0]).len(), &store["list"][0]["title"], &store["list"][0]["model"]), (1, &json!("Привет 👋 мир"), &json!("m")));
        record(&mut store, "a", "1", &Snapshot { text: "part".into(), phase: Phase::Failed("cut".into()), note: None });
        let (text, busy, below) = present(&store["list"][0]["turns"][0], None);
        assert_eq!((text.as_str(), busy), ("part", false));
        assert!(below.contains("cut"));
    }

    #[test]
    fn old_conversations_are_dropped_but_not_the_current_one() {
        let mut store = json!({});
        for n in 0..MAX_CHATS + 5 {
            put_turn(&mut store, &n.to_string(), "", json!({"id": "t", "asked": "q", "answer": "a"}));
        }
        assert_eq!(chats(&store).len(), MAX_CHATS);
        assert!(find(&store, "0").is_none() && find(&store, "54").is_some());
        for n in 0..MAX_TURNS + 3 {
            put_turn(&mut store, "54", "", json!({"id": n.to_string(), "asked": "q", "answer": "a"}));
        }
        assert_eq!(turns(find(&store, "54").unwrap()).len(), MAX_TURNS);
    }

    #[test]
    fn only_answered_turns_within_the_limit_are_sent() {
        let turn = |asked: &str, answer: &str| json!({"asked": asked, "answer": answer});
        let messages = context(&[turn("a", "b"), turn("c", ""), turn("d", "e")], "f");
        let said: Vec<&str> = messages.iter().map(|m| ui::text(m, "content")).collect();
        assert_eq!(said, ["a", "b", "d", "e", "f"]);
        assert_eq!(messages[1]["role"], "assistant");
        let long = "x".repeat(CONTEXT_BYTES);
        assert_eq!(context(&[turn("a", "b"), turn("c", &long)], "f").len(), 1);
    }
}
