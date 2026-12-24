//! AI Chat. The search bar is where messages are typed; the newest message is on top.
//!
//! Chats stay in the extension's private folder and are bounded: see the constants.
use super::{api, footnote, get, instruction_for_chat, live, model_list, models_failed, no_key, put, selected, stop, Live};
use crate::kit::{self, Panel};
use api::{Phase, Question, Run, Snapshot};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MAX_CHATS: usize = 50;
const MAX_MESSAGES: usize = 200;
const MAX_MESSAGE: usize = 100_000;
const MAX_BYTES: usize = 3_000_000;
/// What is sent along with a new message.
const CONTEXT_MESSAGES: usize = 40;
const CONTEXT_BYTES: usize = 400_000;
const PAGE: usize = 50;
const UNREADABLE: &str = "The saved chats are damaged or in use.";

fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", chrono::Utc::now().timestamp_micros(), NEXT.fetch_add(1, Ordering::Relaxed))
}

fn chats(store: &Value) -> &[Value] {
    kit::list(&store["chats"])
}

fn find<'a>(store: &'a Value, id: &str) -> Option<&'a Value> {
    chats(store).iter().find(|c| c["id"] == id)
}

fn find_mut<'a>(store: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    store["chats"].as_array_mut()?.iter_mut().find(|c| c["id"] == id)
}

fn message_mut<'a>(store: &'a mut Value, target: &(String, String)) -> Option<&'a mut Value> {
    find_mut(store, &target.0)?["messages"].as_array_mut()?.iter_mut().find(|m| m["id"] == target.1.as_str())
}

/// Opens an empty chat, the existing one if there is one, and returns its id.
fn fresh(store: &mut Value) -> String {
    if let Some(empty) = chats(store).iter().find(|c| kit::list(&c["messages"]).is_empty()) {
        return ui::text(empty, "id").to_owned();
    }
    let names: HashSet<&str> = chats(store).iter().map(|c| ui::text(c, "name")).collect();
    let name = (1..).map(|n| format!("New Chat {n}")).find(|n| !names.contains(n.as_str())).unwrap_or_default();
    // "auto" means that the name may be replaced by one about the topic.
    insert(store, json!({"id": new_id(), "name": name, "auto": true, "messages": []}))
}

fn insert(store: &mut Value, chat: Value) -> String {
    let id = ui::text(&chat, "id").to_owned();
    if !store["chats"].is_array() {
        store["chats"] = json!([]);
    }
    if let Some(all) = store["chats"].as_array_mut() {
        all.insert(0, chat);
    }
    id
}

/// Drops the oldest messages and chats beyond the limits, but never the chat `keep`.
fn tidy(store: &mut Value, keep: &str) {
    let Some(all) = store["chats"].as_array_mut() else {
        return;
    };
    for chat in all.iter_mut() {
        if let Some(messages) = chat["messages"].as_array_mut() {
            let extra = messages.len().saturating_sub(MAX_MESSAGES);
            messages.drain(..extra);
        }
    }
    let mut sizes: Vec<usize> = all.iter().map(|c| c.to_string().len()).collect();
    while all.len() > MAX_CHATS || sizes.iter().sum::<usize>() > MAX_BYTES {
        let Some(oldest) = all.iter().rposition(|c| c["id"] != keep) else {
            break;
        };
        all.remove(oldest);
        sizes.remove(oldest);
    }
    // One huge chat: give up its oldest messages.
    if let ([chat], [size]) = (all.as_mut_slice(), sizes.as_mut_slice()) {
        if let Some(messages) = chat["messages"].as_array_mut() {
            while *size > MAX_BYTES && messages.len() > 1 {
                *size -= messages.remove(0).to_string().len();
            }
        }
    }
}

/// Earlier turns that have an answer, newest last, within the limits.
fn context(messages: &[Value]) -> Vec<(String, String)> {
    let mut used = 0;
    let mut turns: Vec<(String, String)> = messages
        .iter()
        .rev()
        .map(|m| (ui::text(m, "asked"), ui::text(m, "answer")))
        .filter(|(asked, answer)| !asked.trim().is_empty() && !answer.trim().is_empty())
        .take(CONTEXT_MESSAGES)
        .take_while(|(asked, answer)| {
            used += asked.len() + answer.len();
            used <= CONTEXT_BYTES
        })
        .map(|(asked, answer)| (asked.to_owned(), answer.to_owned()))
        .collect();
    turns.reverse();
    turns
}

async fn change<F>(ctx: &ExtensionContext, edit: F) -> CoreResult
where
    F: FnOnce(&mut Value) + Send + 'static,
{
    sdk::update_store(ctx, "chats", move |store| {
        edit(store);
        Ok(())
    })
    .await
    .map_err(|_| "The chat could not be saved".into())
}

/// Turns a finished question into a chat.
pub async fn adopt(ctx: &ExtensionContext, question: &Question, answer: &str) -> Result<String, String> {
    let asked = if question.text.is_empty() { "Describe the picture." } else { &question.text };
    let id = new_id();
    let name: String = ui::clean_line(asked, 400).chars().take(50).collect();
    let chat = json!({
        "id": id, "name": name, "auto": true, "model": question.model,
        "messages": [{"id": new_id(), "asked": kit::clip(asked, MAX_MESSAGE), "answer": kit::clip(answer, MAX_MESSAGE), "status": "done"}],
    });
    let keep = id.clone();
    change(ctx, move |store| {
        insert(store, chat);
        store["current"] = json!(keep);
        tidy(store, &keep);
    })
    .await?;
    Ok(id)
}

/// The session ended while an answer arrived: keep what is there.
pub async fn keep_partial(ctx: &ExtensionContext, live: &Live) {
    let Some(run) = get(&live.run).filter(|r| r.working() && !r.target.1.is_empty()) else {
        return;
    };
    let text = run.snapshot().text;
    let _ = change(ctx, move |store| {
        if let Some(message) = message_mut(store, &run.target) {
            message["answer"] = json!(kit::clip(&text, MAX_MESSAGE));
            message["status"] = json!("interrupted");
        }
    })
    .await;
}

fn record(store: &mut Value, target: &(String, String), last: &Snapshot) {
    if let Some(message) = message_mut(store, target) {
        message["answer"] = json!(kit::clip(&last.text, MAX_MESSAGE));
        let (status, note) = match &last.phase {
            Phase::Stopped => ("stopped", last.note.clone()),
            Phase::Failed(fault) => ("failed", Some(fault.text.clone())),
            Phase::Working | Phase::Done => ("done", last.note.clone()),
        };
        message["status"] = json!(status);
        message["note"] = json!(note);
    }
}

pub async fn handle(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let result = operate(ctx, op, payload, state).await;
    match result {
        // The app shows only a general text for a failed action.
        Err(reason) if op == "extension:invoke-action" => Ok(kit::notice(&reason)),
        other => other,
    }
}

async fn operate(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => open(ctx, payload, state).await,
        "extension:refresh-session" if state["screen"] == "chat" => chat_view(ctx, payload, state).await,
        "extension:load-more" if state["screen"] == "chat" => {
            state["shown"] = json!(shown(state) + PAGE);
            chat_view(ctx, payload, state).await
        }
        "extension:search-text-changed" if state["screen"] == "chat" => {
            let text = ui::text(payload, "searchText");
            if text.trim() != ui::text(state, "sent") {
                state["sent"] = json!("");
            }
            state["search"] = json!(kit::clip(text, MAX_MESSAGE));
            chat_view(ctx, payload, state).await
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

fn shown(state: &Value) -> usize {
    state["shown"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(PAGE)
}

/// Message ids that some open window is still answering.
fn active() -> HashSet<String> {
    super::sessions().values().filter_map(|l| get(&l.run)).filter(|r| r.working()).map(|r| r.target.1.clone()).collect()
}

async fn open(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::preference(payload, "apiKey").is_empty() {
        return Ok(no_key(state));
    }
    let wanted = ui::text(&payload["launchContext"], "chatId").to_owned();
    let active = active();
    let opened = change(ctx, move |store| {
        let last = ui::text(store, "current").to_owned();
        let id = [wanted, last].into_iter().find(|id| find(store, id).is_some());
        let id = id.or_else(|| chats(store).first().map(|c| ui::text(c, "id").to_owned())).unwrap_or_else(|| fresh(store));
        store["current"] = json!(id);
        // Left over when Tezbar was closed during an answer.
        for chat in store["chats"].as_array_mut().into_iter().flatten() {
            for message in chat["messages"].as_array_mut().into_iter().flatten() {
                if message["status"] == "working" && !active.contains(ui::text(message, "id")) {
                    message["status"] = json!("interrupted");
                }
            }
        }
    })
    .await;
    let Ok(store) = opened else {
        let mut view = View::default();
        let actions = vec![view.act("Try Again", "refresh", Value::Null)];
        return Ok(kit::message(view, state, "Could not open your chats", UNREADABLE, actions));
    };
    show_chat(state, ui::text(&store, "current"));
    chat_view(ctx, payload, state).await
}

fn show_chat(state: &mut Value, id: &str) {
    state["screen"] = json!("chat");
    state["chat"] = json!(id);
    state["shown"] = json!(PAGE);
}

async fn switch(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> CoreResult {
    let current = id.to_owned();
    change(ctx, move |store| store["current"] = json!(current)).await?;
    show_chat(state, id);
    chat_view(ctx, payload, state).await
}

async fn load(ctx: &ExtensionContext) -> CoreResult {
    sdk::read_store(ctx, "chats").await.map_err(|_| UNREADABLE.into())
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let live = live(payload);
    let run = get(&live.run);
    let id = ui::text(state, "chat").to_owned();
    let message = |store: &Value| {
        find(store, &id).and_then(|c| kit::list(&c["messages"]).iter().find(|m| m["id"] == data)).cloned().unwrap_or_default()
    };
    match verb.as_str() {
        "settings" => kit::settings(ctx).await,
        "refresh" if state["screen"] == "models" => models(ctx, payload, state).await,
        "refresh" => open(ctx, payload, state).await,
        "send" => {
            let draft = ui::text(state, "search").trim().to_owned();
            if draft.is_empty() || draft == ui::text(state, "sent") {
                return Ok(compose(state, ""));
            }
            post(ctx, payload, state, draft, None).await
        }
        "compose" => Ok(compose(state, "")),
        "compose-send" => {
            let text = composed(payload, state).trim().to_owned();
            if text.is_empty() {
                return Ok(kit::notice("Type a message first"));
            }
            post(ctx, payload, state, text, None).await
        }
        "append" => {
            let typed = match state["screen"] == "compose" {
                true => composed(payload, state),
                false => ui::text(state, "search"),
            };
            match selected(ctx).await {
                Some(text) => {
                    let joined = format!("{typed}{}{text}", if typed.trim().is_empty() { "" } else { "\n\n" });
                    Ok(compose(state, &joined))
                }
                None => Ok(kit::notice("No text is selected in another app")),
            }
        }
        "stop" => {
            if let Some(run) = run {
                stop(&run).await;
            }
            chat_view(ctx, payload, state).await
        }
        "retry" => {
            let asked = ui::text(&message(&load(ctx).await?), "asked").to_owned();
            if asked.is_empty() {
                return chat_view(ctx, payload, state).await;
            }
            post(ctx, payload, state, asked, data.as_str().map(str::to_owned)).await
        }
        "copy-answer" | "copy-prompt" => {
            let store = load(ctx).await?;
            let (key, done) = if verb == "copy-answer" { ("answer", "Answer copied") } else { ("asked", "Message copied") };
            kit::copy(ctx, ui::text(&message(&store), key), done).await
        }
        "copy-all" => {
            let store = load(ctx).await?;
            kit::copy(ctx, &transcript(find(&store, &id).unwrap_or(&Value::Null)), "Chat copied").await
        }
        "full" => {
            let mut view = View::default();
            let actions = vec![view.act("Copy Answer", "copy-answer", data.clone())];
            let back = view.hook("back", Value::Null);
            let markdown = api::answer_markdown(ui::text(&message(&load(ctx).await?), "answer"));
            state["screen"] = json!("full");
            let root = ui::node("Detail", json!({"markdown": markdown, "navigationTitle": "Answer", "actionIds": actions, "backActionId": back}), vec![]);
            Ok(kit::show(view, state, "Answer", root))
        }
        "select" => {
            let wanted = kit::field(payload, "value").to_owned();
            if find(&load(ctx).await?, &wanted).is_none() {
                return chat_view(ctx, payload, state).await;
            }
            switch(ctx, payload, state, &wanted).await
        }
        "step" => {
            let store = load(ctx).await?;
            let ids: Vec<&str> = chats(&store).iter().map(|c| ui::text(c, "id")).collect();
            let at = ids.iter().position(|i| *i == id).unwrap_or(0);
            let next = if data == 1 { at + 1 } else { at + ids.len().saturating_sub(1) };
            match ids.get(next.checked_rem(ids.len()).unwrap_or(0)) {
                Some(next) => switch(ctx, payload, state, next).await,
                None => open(ctx, payload, state).await,
            }
        }
        "new" => {
            let store = change(ctx, |store| {
                let id = fresh(store);
                tidy(store, &id);
                store["current"] = json!(id);
            })
            .await?;
            show_chat(state, ui::text(&store, "current"));
            chat_view(ctx, payload, state).await
        }
        "delete" => {
            let store = load(ctx).await?;
            let name = find(&store, &id).map(|c| ui::text(c, "name").to_owned()).unwrap_or_default();
            if !kit::confirm(ctx, &format!("Delete \"{name}\"?"), "The chat and its messages are deleted from this computer.", "Delete Chat").await? {
                return Ok(sdk::unchanged());
            }
            if let Some(run) = run.filter(|r| r.target.0 == id) {
                stop(&run).await;
                put(&live.run, None);
            }
            let store = change(ctx, move |store| {
                if let Some(all) = store["chats"].as_array_mut() {
                    all.retain(|c| c["id"] != id.as_str());
                }
                let next = chats(store).first().map(|c| ui::text(c, "id").to_owned()).unwrap_or_else(|| fresh(store));
                store["current"] = json!(next);
            })
            .await?;
            show_chat(state, ui::text(&store, "current"));
            Ok(kit::with_notice(chat_view(ctx, payload, state).await?, "Chat deleted", true))
        }
        "model" => models(ctx, payload, state).await,
        "choose" => {
            let name = api::current_model(data.as_str().unwrap_or_default());
            change(ctx, move |store| {
                if let Some(chat) = find_mut(store, &id) {
                    chat["model"] = json!(name);
                }
            })
            .await?;
            state["screen"] = json!("chat");
            chat_view(ctx, payload, state).await
        }
        _ => {
            state["screen"] = json!("chat");
            chat_view(ctx, payload, state).await
        }
    }
}

async fn model_of(ctx: &ExtensionContext, chat: &Value) -> String {
    match ui::text(chat, "model") {
        "" => super::default_model(ctx).await,
        name => api::current_model(name),
    }
}

async fn models(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    state["screen"] = json!("models");
    match api::models(&kit::preference(payload, "apiKey")).await {
        Ok(list) => state["models"] = json!(list),
        Err(fault) => {
            let mut reply = models_failed(state, &fault);
            // Leave the failure with Back, as from the list itself.
            state["actions"]["models-back"] = json!({"verb": "back", "data": null});
            reply["root"]["props"]["backActionId"] = json!("models-back");
            return Ok(reply);
        }
    }
    let store = load(ctx).await?;
    let current = model_of(ctx, find(&store, ui::text(state, "chat")).unwrap_or(&Value::Null)).await;
    Ok(model_list(state, "Model of This Chat", &current, "Use in This Chat", Some("back")))
}

fn composed<'a>(payload: &'a Value, state: &Value) -> &'a str {
    kit::field(payload, &format!("message-{}", state["form"]))
}

/// A form for a longer message. Each one has a new field id: the app keeps typed text by id.
fn compose(state: &mut Value, text: &str) -> Value {
    let number = state["form"].as_u64().unwrap_or(0) + 1;
    state["form"] = json!(number);
    state["screen"] = json!("compose");
    let mut view = View::default();
    let send = view.send("Send to Gemini", "compose-send", Value::Null);
    let append = view.send("Append Selected Text", "append", Value::Null);
    view.shortcut(&append, "v", true);
    let back = view.hook("back", Value::Null);
    let field = json!({"id": format!("message-{number}"), "title": "Message", "placeholder": "Message Gemini", "value": text});
    let props = json!({"navigationTitle": "New Message", "actionIds": [send, append], "backActionId": back});
    let root = ui::node("Form", props, vec![ui::node("Form.TextArea", field, vec![])]);
    kit::show(view, state, "New Message", root)
}

/// Sends a message, or with `again` the same message once more.
async fn post(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: String, again: Option<String>) -> CoreResult {
    let key = kit::preference(payload, "apiKey");
    if key.is_empty() {
        return Ok(no_key(state));
    }
    if text.len() > MAX_MESSAGE {
        return Ok(kit::notice("This message is too long. Shorten it to about 100,000 characters."));
    }
    let live = live(payload);
    if get(&live.run).is_some_and(|r| r.working()) {
        return Ok(kit::notice("Gemini is still answering. Wait, or stop it first."));
    }
    let chat = ui::text(state, "chat").to_owned();
    let target = (chat.clone(), again.clone().unwrap_or_else(new_id));
    let (own, asked) = (target.clone(), text.clone());
    let store = change(ctx, move |store| {
        if let Some(messages) = find_mut(store, &own.0).and_then(|c| c["messages"].as_array_mut()) {
            messages.retain(|m| m["id"] != own.1.as_str());
            messages.push(json!({"id": own.1, "asked": asked, "answer": "", "status": "working"}));
        }
        tidy(store, &own.0);
    })
    .await?;
    let Some(entry) = find(&store, &chat) else {
        return Err("This chat no longer exists".into());
    };
    let messages = kit::list(&entry["messages"]);
    let question = Question {
        model: model_of(ctx, entry).await,
        system: instruction_for_chat(payload),
        before: context(messages.split_last().map(|(_, earlier)| earlier).unwrap_or_default()),
        text: text.clone(),
        images: vec![],
        threshold: kit::preference(payload, "safetyThreshold"),
    };
    let first = (entry["auto"] == true).then(|| (key.clone(), question.model.clone(), ui::text(&messages[0], "asked").to_owned()));
    let saved = target.clone();
    let run = api::start(ctx, question, key, target, move |ctx, last| async move {
        let done = last.phase == Phase::Done;
        let own = saved.clone();
        let stored = change(&ctx, move |store| record(store, &own, &last)).await;
        if let (true, Some(first)) = (done, first) {
            let session = ctx.clone();
            // The chat already works under its first name, so nothing waits for this.
            let _ = ctx.spawn(async move { name_chat(&session, saved.0, first).await });
        }
        stored.err().map(|_| "This answer could not be saved.".to_owned())
    })?;
    put(&live.run, Some(run));
    if text == ui::text(state, "search").trim() {
        state["sent"] = json!(text);
    }
    state["screen"] = json!("chat");
    chat_view(ctx, payload, state).await
}

async fn name_chat(ctx: &ExtensionContext, chat: String, (key, model, first): (String, String, String)) {
    let Some(title) = api::chat_title(&key, &model, &first).await else {
        return;
    };
    let renamed = change(ctx, move |store| {
        if let Some(chat) = find_mut(store, &chat).filter(|c| c["auto"] == true) {
            chat["name"] = json!(title);
            chat["auto"] = json!(false);
        }
    });
    if renamed.await.is_ok() {
        let _ = ctx.invalidate();
    }
}

fn transcript(chat: &Value) -> String {
    kit::list(&chat["messages"])
        .iter()
        .map(|m| format!("You:\n{}\n\nGemini:\n{}", ui::text(m, "asked").trim(), ui::text(m, "answer").trim()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What a message shows: its text, whether it is still arriving, and the line below it.
fn shown_message(message: &Value, run: Option<&Arc<Run>>) -> (String, bool, String) {
    if let Some(run) = run.filter(|r| message["id"] == r.target.1.as_str()) {
        let now = run.snapshot();
        return (now.text, now.phase == Phase::Working, footnote(&now.phase, now.note.as_deref()));
    }
    let note = message["note"].as_str();
    let below = match ui::text(message, "status") {
        "stopped" => footnote(&Phase::Stopped, note),
        "interrupted" => footnote(&Phase::Done, Some("This answer was interrupted.")),
        "failed" => footnote(&Phase::Done, Some(&format!("Incomplete answer. {}", note.unwrap_or_default()))),
        _ => footnote(&Phase::Done, note),
    };
    (ui::text(message, "answer").to_owned(), message["status"] == "working", below)
}

async fn chat_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let store = load(ctx).await?;
    let Some(chat) = find(&store, ui::text(state, "chat")) else {
        // Deleted, for example in another window.
        return Box::pin(open(ctx, payload, state)).await;
    };
    let run = get(&live(payload).run);
    let working = run.as_ref().is_some_and(|r| r.working());
    let draft = ui::text(state, "search").trim();
    let new_text = !draft.is_empty() && draft != ui::text(state, "sent");
    let messages = kit::list(&chat["messages"]);
    let limit = shown(state).min(MAX_MESSAGES);

    let mut view = View::default();
    let send = view.act("Send to Gemini", "send", Value::Null);
    let stop = working.then(|| view.act("Stop", "stop", Value::Null));
    let mut common = vec![view.act("Write a Longer Message", "compose", Value::Null)];
    let mut also = |view: &mut View, title: &str, verb: &str, data: Value, key: &str, shift: bool| {
        let id = view.act(title, verb, data);
        view.shortcut(&id, key, shift);
        common.push(id);
    };
    also(&mut view, "Append Selected Text", "append", Value::Null, "v", true);
    also(&mut view, "New Chat", "new", Value::Null, "n", false);
    also(&mut view, "Next Chat", "step", json!(1), "]", false);
    also(&mut view, "Previous Chat", "step", json!(-1), "[", false);
    also(&mut view, "Choose Model", "model", Value::Null, "j", false);
    also(&mut view, "Copy Whole Chat", "copy-all", Value::Null, "c", true);
    also(&mut view, "Delete Chat", "delete", Value::Null, "d", true);

    let mut rows = vec![];
    for (i, message) in messages.iter().rev().take(limit).enumerate() {
        let id = &message["id"];
        let (text, busy, below) = shown_message(message, run.as_ref());
        // Only the last message can be asked again: later ones build on the others.
        let retry = (i == 0 && !working).then(|| view.act("Ask Again", "retry", id.clone()));
        let failed = matches!(ui::text(message, "status"), "failed" | "interrupted" | "stopped");
        let mut actions = vec![];
        if failed && !new_text {
            actions.extend(retry.clone());
        }
        actions.push(send.clone());
        actions.extend(stop.clone());
        if !text.trim().is_empty() {
            actions.push(view.act("Copy Answer", "copy-answer", id.clone()));
            actions.push(view.act("Show Full Answer", "full", id.clone()));
        }
        actions.push(view.act("Copy Message", "copy-prompt", id.clone()));
        actions.extend(retry);
        if message["status"] == "failed" {
            actions.push(view.act("Open Settings", "settings", Value::Null));
        }
        actions.extend(common.iter().cloned());
        let mut once = HashSet::new();
        actions.retain(|a| once.insert(a.clone()));

        let asked = ui::text(message, "asked");
        let answer = if busy && text.trim().is_empty() {
            "Waiting for Gemini…".to_owned()
        } else {
            api::answer_markdown(&kit::clip(&text, if i == 0 { 200_000 } else { 8000 }))
        };
        let markdown = format!("> {}\n\n{answer}{below}", ui::escape_markdown(&kit::clip(asked, 2000)).replace('\n', "\n> "));
        let detail = ui::node("List.Item.Detail", json!({"markdown": markdown, "isLoading": busy}), vec![]);
        let status = if busy { Some("Answering") } else { failed.then_some("Incomplete") };
        let mut row = ui::list_item(id.as_str().unwrap_or_default(), &ui::clean_line(asked, 200), "", status, actions);
        row["children"] = json!([detail]);
        rows.push(row);
    }
    let mut idle = vec![send];
    idle.extend(stop);
    idle.extend(common);
    let any = !rows.is_empty();
    if !any {
        rows.push(ui::empty("List.EmptyView", "Start a conversation", "Type a message above and press Enter.", &idle));
    }
    let options = chats(&store).iter().map(|c| (ui::text(c, "id").to_owned(), ui::text(c, "name").to_owned())).collect();
    let picker = kit::dropdown(&mut view, "Chat", ui::text(chat, "id"), "select", &[("Chats", options)]);
    let title = format!("{} · {}", ui::text(chat, "name"), model_of(ctx, chat).await);
    let root = ui::node(
        "List",
        json!({
            "navigationTitle": title,
            "searchBarPlaceholder": "Message Gemini",
            "searchBarAccessory": picker,
            "__hasServerSearch": true,
            "filtering": false,
            "isShowingDetail": any,
            "isLoading": working,
            "actionIds": idle,
            "pagination": {"hasMore": messages.len() > limit, "pageSize": PAGE},
        }),
        rows,
    );
    Ok(kit::show(view, state, "AI Chat", root))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: usize, asked: &str, answer: &str) -> Value {
        json!({"id": id.to_string(), "asked": asked, "answer": answer, "status": "done"})
    }

    #[test]
    fn an_empty_chat_is_reused_and_names_are_unique() {
        let mut store = json!({});
        let first = fresh(&mut store);
        assert_eq!(fresh(&mut store), first);
        find_mut(&mut store, &first).unwrap()["messages"] = json!([message(1, "a", "b")]);
        let second = fresh(&mut store);
        assert_ne!(first, second);
        assert_eq!(find(&store, &second).unwrap()["name"], "New Chat 2");
    }

    #[test]
    fn storage_is_bounded_but_the_open_chat_stays() {
        let mut store = json!({});
        for i in 0..MAX_CHATS + 10 {
            insert(&mut store, json!({"id": i.to_string(), "messages": [message(0, "a", "b")]}));
        }
        // "0" is the oldest chat and still open.
        tidy(&mut store, "0");
        assert_eq!(chats(&store).len(), MAX_CHATS);
        assert!(find(&store, "0").is_some() && find(&store, "1").is_none());

        let long: Vec<Value> = (0..MAX_MESSAGES + 20).map(|i| message(i, "a", &"я".repeat(25_000))).collect();
        find_mut(&mut store, "0").unwrap()["messages"] = json!(long);
        tidy(&mut store, "0");
        assert!(store.to_string().len() < MAX_BYTES + 60_000);
        let kept = kit::list(&find(&store, "0").unwrap()["messages"]);
        assert_eq!(kept.last().unwrap()["id"], (MAX_MESSAGES + 19).to_string(), "the newest message stays");
    }

    #[test]
    fn context_keeps_order_and_skips_messages_without_an_answer() {
        let messages = [message(1, "a", "1"), message(2, "b", ""), message(3, "c", "3")];
        assert_eq!(context(&messages), [("a".into(), "1".into()), ("c".into(), "3".into())]);
        let big: Vec<Value> = (0..10).map(|i| message(i, "a", &"x".repeat(100_000))).collect();
        assert_eq!(context(&big).len(), 3);
        assert!(context(&[]).is_empty());
    }
}
