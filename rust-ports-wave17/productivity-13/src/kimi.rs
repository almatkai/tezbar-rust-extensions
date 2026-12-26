//! Kimi: conversations with the models of Moonshot AI, with your own API key. After Grok AI of the
//! accepted lane `productivity-05`.
//!
//! An answer arrives in the background (`task`). A turn is kept when its answer is complete, or
//! when it was stopped after some text had arrived.
use crate::{
    kit::{self, Panel, Step, View},
    task::{self, Fault, Phase, Run, Snapshot},
};
use chats::{Chat, Turn, CHATS, HISTORY, SAVED};
use models::Model;
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod api;
mod chats;
mod models;

const KEY: &str = "Kimi API key";

fn ask_screen(text: &str) -> Value {
    json!({"screen": "ask", "q": text, "live": true})
}

fn long_screen(text: &str) -> Value {
    json!({"screen": "form", "n": kit::now(), "text": text})
}

// ---- Asking ----

/// The question that is being answered, and the conversation it belongs to.
fn asked(now: &Snapshot) -> (Chat, Turn) {
    let part = |name: &str| now.extra[name].clone();
    (serde_json::from_value(part("chat")).unwrap_or_default(), serde_json::from_value(part("turn")).unwrap_or_default())
}

struct Job {
    session: String,
    key: String,
    model: Model,
    chat: Chat,
    turn: Turn,
    stream: bool,
}

async fn work(ctx: ExtensionContext, run: Arc<Run>, job: Job) -> Result<(), Fault> {
    let question = api::Question { key: &job.key, model: &job.model, before: &job.chat.turns, text: &job.turn.question, stream: job.stream };
    api::answer(&ctx, &run, &question).await?;
    let now = run.snapshot();
    let turn = Turn { answer: now.text.trim().to_owned(), thoughts: ui::text(&now.extra, "thoughts").to_owned(), ..job.turn };
    chats::finish(&ctx, &job.session, job.chat, turn).await?;
    Ok(())
}

/// Sends a question. Without a text the form for a long question opens.
async fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        kit::push(state, long_screen(""));
        return Ok(());
    }
    if task::run(payload).is_some_and(|run| run.working()) {
        return Err("An answer is still arriving. Wait for it, or stop it first.".into());
    }
    let key = kit::key(payload, "apiKey", KEY)?;
    let (session, new) = (chats::session(payload), kit::new_id()?);
    let chat = chats::with(&session, |chat| {
        if chat.id.is_empty() {
            (chat.id, chat.created) = (new, kit::now());
        }
        chat.clone()
    });
    let model = models::find(&models::all(ctx).await?, &chat.model);
    let turn = Turn { id: kit::new_id()?, question: text.to_owned(), created: kit::now(), ..Turn::default() };
    let extra = json!({"chat": chat, "turn": turn});
    let job = Job { session, key, model, chat, turn, stream: kit::checked(payload, "useStream") };
    task::start(ctx, payload, extra, |ctx, run| work(ctx, run, job))?;
    kit::change_top(state, &json!({"q": ""}));
    Ok(())
}

/// Ends the answer. What has arrived is kept; without any text the question goes back into the
/// search field.
async fn stop(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), String> {
    let Some(run) = task::run(payload) else { return Ok(()) };
    if !run.stop().await {
        return Ok(());
    }
    let now = run.snapshot();
    if now.phase != Phase::Stopped {
        return Ok(());
    }
    let ((chat, turn), answer) = (asked(&now), now.text.trim());
    if answer.is_empty() {
        take_back(payload, state);
        return Ok(());
    }
    let turn = match now.extra["thoughts"].as_str() {
        // It was complete and only being saved. The same turn is never kept twice.
        Some(thoughts) => Turn { answer: answer.to_owned(), thoughts: thoughts.to_owned(), ..turn },
        None => Turn { answer: format!("{answer}\n\n*Stopped*"), ..turn },
    };
    chats::finish(ctx, &chats::session(payload), chat, turn).await
}

fn take_back(payload: &Value, state: &mut Value) {
    if let Some(run) = task::run(payload).filter(|run| !run.working()) {
        if kit::top(state)["q"].is_string() {
            kit::change_top(state, &json!({"q": asked(&run.snapshot()).1.question}));
        }
        task::forget(payload);
    }
}

// ---- Screens ----

fn turn_markdown(question: &str, answer: &str, room: usize) -> String {
    format!("{answer}\n\n---\n\n**Your question**\n\n{}", kit::plain(&kit::clip(question, room / 4)))
}

fn save_action(view: &mut View, id: &str) -> String {
    let save = view.act("Save Answer", "save-answer", id);
    view.keyed(save, &["cmd"], "s")
}

fn ask_view(state: &mut Value, all: &[Model], now: Option<Snapshot>, chat: &Chat) -> Value {
    let mut view = View::default();
    let model = models::find(all, &chat.model);
    let now = now.filter(|now| asked(now).0.id == chat.id && matches!(now.phase, Phase::Working | Phase::Failed(_)));
    let room = kit::room(chat.turns.len() + 1);
    let answer = view.act("Get Answer", "send", Value::Null);
    let long = view.act("Full Text Input", "long", Value::Null);
    let long = view.keyed(long, &["cmd"], "t");
    let settings = view.act("Open Settings", "settings", Value::Null);
    let (mut rows, mut busy, mut unsaved) = (vec![], false, String::new());
    if let Some(now) = &now {
        let turn = asked(now).1;
        let text = kit::foreign_markdown(&kit::clip(now.text.trim(), room));
        let known = chat.turns.iter().any(|old| old.id == turn.id);
        let shown = match &now.phase {
            Phase::Failed(fault) if known => {
                unsaved = format!("\n\n**This answer is not saved.** {}", ui::escape_markdown(&fault.text));
                None
            }
            Phase::Failed(fault) => {
                let mut actions = vec![view.act("Try Again", "retry", Value::Null), view.act("Edit Question", "take-back", Value::Null), settings.clone()];
                if fault.key {
                    actions.rotate_right(1);
                }
                Some((actions, "Failed", format!("{text}\n\n**The question was not answered.** {}", ui::escape_markdown(&fault.text))))
            }
            _ if known => None,
            _ => {
                busy = true;
                let text = if text.is_empty() { "*Thinking…*".into() } else { text };
                Some((vec![view.act("Stop", "stop", Value::Null)], "Answering", text))
            }
        };
        if let Some((actions, status, text)) = shown {
            let mut row = kit::row(&turn.id, &kit::line(&turn.question), "", "💬", &[status], &actions);
            kit::aside(&mut row, &turn_markdown(&turn.question, &text, room), vec![]);
            rows.push(row);
        }
    }
    for (number, turn) in chat.turns.iter().enumerate().rev().take(kit::MAX_ROWS) {
        let id = turn.id.as_str();
        let restart = view.danger("Start New Conversation", "restart", Value::Null);
        let actions = [
            answer.clone(),
            view.act("Copy Answer", "copy-answer", id),
            view.act("Copy Question", "copy-question", id),
            save_action(&mut view, id),
            long.clone(),
            view.keyed(restart, &["cmd", "shift"], "n"),
            settings.clone(),
        ];
        let mut row = kit::row(id, &kit::line(&turn.question), "", "💬", &[&format!("#{}", number + 1)], &actions);
        let mut text = turn_markdown(&turn.question, &kit::foreign_markdown(&kit::clip(&turn.answer, room)), room);
        if number + 1 == chat.turns.len() {
            text += &unsaved;
        }
        kit::aside(&mut row, &text, vec![]);
        rows.push(row);
    }
    if rows.is_empty() {
        let mut row = kit::row("ask", "Ask Anything", "", "💬", &[], &[answer, long, settings]);
        let text = format!("# Ask Kimi\n\nType a question and press Enter. The answer comes from **{}** ({}).", ui::escape_markdown(&kit::line(&model.name)), ui::escape_markdown(&model.option));
        kit::aside(&mut row, &text, vec![]);
        rows.push(row);
    }
    let options: Vec<(&str, &str)> = all.iter().map(|model| (model.id.as_str(), model.name.as_str())).collect();
    let menu = kit::menu(&mut view, "Select Model", &model.id, "model", &options);
    let hint = if chat.turns.is_empty() { "Ask a question" } else { "Ask another question" };
    let props = json!({"searchBarPlaceholder": hint, "searchBarAccessory": menu, "isShowingDetail": true, "isLoading": busy});
    kit::finish(state, view, "Ask", ui::node("List", props, rows))
}

fn long_form(state: &mut Value, all: &[Model], chosen: &str) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let field = |name: &str| format!("{name}-{}", screen["n"]);
    let actions = [view.send("Submit", "send-long", Value::Null)];
    let options: Vec<(&str, &str)> = all.iter().map(|model| (model.id.as_str(), model.name.as_str())).collect();
    let fields = vec![
        kit::field("TextArea", &field("question"), "Question", ui::text(&screen, "text"), "Type your question here"),
        kit::choice(&field("model"), "Model", &models::find(all, chosen).id, &options),
    ];
    kit::finish(state, view, "Ask", kit::form(&actions, fields))
}

/// The store that the list on the screen shows.
fn which(state: &Value) -> &'static str {
    let screen = kit::top(state);
    [SAVED, CHATS].into_iter().find(|list| *list == ui::text(&screen, "list")).unwrap_or(HISTORY)
}

fn answer_rows(view: &mut View, state: &Value, turns: &[Turn], list: &str) -> Vec<Value> {
    let query = kit::query(state);
    let found: Vec<&Turn> = turns.iter().filter(|turn| kit::matches(&query, &[&turn.question, &turn.answer])).take(kit::MAX_ROWS).collect();
    let room = kit::room(found.len());
    let (one, every) = if list == SAVED { ("Unsave", "Clear All") } else { ("Remove", "Clear History") };
    let mut rows = vec![];
    for turn in found {
        let id = turn.id.as_str();
        let mut actions = vec![view.act("Copy Answer", "copy-answer", id), view.act("Copy Question", "copy-question", id)];
        if list == HISTORY {
            actions.push(save_action(view, id));
        }
        let remove = view.danger(one, "remove", id);
        actions.extend([view.keyed(remove, &["cmd"], "d"), view.danger(every, "clear", Value::Null), view.act("Open Settings", "settings", Value::Null)]);
        let mut row = kit::row(id, &kit::line(&turn.question), "", "💬", &[&kit::clip(&kit::local_time(turn.created), 10)], &actions);
        kit::aside(&mut row, &turn_markdown(&turn.question, &kit::foreign_markdown(&kit::clip(&turn.answer, room)), room), vec![]);
        rows.push(row);
    }
    rows
}

fn chat_rows(view: &mut View, state: &Value, all: &[Chat], models: &[Model]) -> Vec<Value> {
    let query = kit::query(state);
    let fits = |chat: &&Chat| chat.turns.iter().any(|turn| kit::matches(&query, &[&turn.question, &turn.answer]));
    let (mut pinned, mut recent) = (vec![], vec![]);
    let mut found: Vec<&Chat> = all.iter().filter(fits).collect();
    found.sort_by_key(|chat| (!chat.pinned, std::cmp::Reverse(chat.updated)));
    for chat in found.into_iter().take(kit::MAX_ROWS) {
        let id = chat.id.as_str();
        let remove = view.danger("Remove", "remove", id);
        let actions = [
            view.act("Continue Ask", "continue", id),
            view.act(if chat.pinned { "Unpin Conversation" } else { "Pin Conversation" }, "pin", id),
            view.keyed(remove, &["cmd"], "d"),
            view.danger("Clear History", "clear", Value::Null),
            view.act("Open Settings", "settings", Value::Null),
        ];
        let last = chat.turns.last().map(|turn| kit::clip(&kit::line(&turn.answer), 80)).unwrap_or_default();
        let notes = [kit::line(&models::find(models, &chat.model).name), kit::clip(&kit::local_time(chat.created), 10)];
        let row = kit::row(id, &kit::line(chat.title()), &last, "💬", &[&notes[0], &notes[1]], &actions);
        if chat.pinned { pinned.push(row) } else { recent.push(row) }
    }
    let sections = [("Pinned", pinned), ("Recent", recent)].into_iter().filter(|(_, rows)| !rows.is_empty());
    sections.map(|(title, rows)| ui::section(title, rows)).collect()
}

async fn list_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, list) = (View::default(), which(state));
    let rows = if list == CHATS {
        chat_rows(&mut view, state, &chats::read(ctx, list).await?, &models::all(ctx).await?)
    } else {
        answer_rows(&mut view, state, &chats::read(ctx, list).await?, list)
    };
    let (title, nothing, text) = match list {
        SAVED => ("Saved Answers", "No Saved Answers", "Use the action Save Answer to keep one here."),
        CHATS => ("Conversations", "No Conversations", "Your conversations with Kimi appear here."),
        _ => ("History", "No History", "Your questions to Kimi appear here."),
    };
    if rows.is_empty() {
        let (nothing, text) = if kit::query(state).trim().is_empty() { (nothing, text) } else { ("No Matches", "Try another word.") };
        return Ok(kit::notice(state, view, nothing, text, &[]));
    }
    Ok(kit::finish(state, view, title, ui::node("List", json!({"searchBarPlaceholder": "Search questions and answers", "isShowingDetail": list != CHATS}), rows)))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(page) = kit::damaged(ctx, state, &[HISTORY, SAVED, CHATS, models::OWN]).await {
        return Ok(page);
    }
    let screen = kit::top(state);
    let name = ui::text(&screen, "screen");
    if matches!(name, "ask" | "form") {
        if let Err(reason) = kit::key(payload, "apiKey", KEY) {
            return Ok(kit::needs_settings(state, &reason, "You can create a key at platform.kimi.ai."));
        }
    }
    if matches!(name, "ask" | "models") {
        models::keep_fresh(ctx, payload).await;
    }
    match name {
        "ask" | "form" => {
            // Before the conversation: an answer that is completed in between is then in both, and not in neither.
            let now = task::run(payload).map(|run| run.snapshot());
            let chat = chats::with(&chats::session(payload), |chat| chat.clone());
            let all = models::all(ctx).await?;
            Ok(if name == "form" { long_form(state, &all, &chat.model) } else { ask_view(state, &all, now, &chat) })
        }
        "models" => models::list(ctx, state).await,
        "model" => models::form(ctx, state).await,
        "library" => models::library(state).await,
        _ => list_view(ctx, state).await,
    }
}

// ---- Actions ----

/// The answer an action is about: of the open conversation, or of the list on the screen.
async fn turn(ctx: &ExtensionContext, payload: &Value, state: &Value, id: &str) -> Result<Turn, String> {
    let turns = if kit::top(state)["screen"] == "ask" {
        chats::with(&chats::session(payload), |chat| chat.turns.clone())
    } else {
        chats::read(ctx, which(state)).await?
    };
    turns.into_iter().find(|turn| turn.id == id).ok_or_else(|| "This answer no longer exists".into())
}

/// Starts an empty conversation. The old one stays in the command Conversations.
async fn restart(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<bool, String> {
    if !kit::confirm(ctx, "Start a new conversation?", "This one stays in Conversations.", "Start New").await? {
        return Ok(false);
    }
    stop(ctx, payload, state).await?;
    task::forget(payload);
    chats::with(&chats::session(payload), |chat| *chat = Chat { model: chat.model.clone(), ..Chat::default() });
    kit::change_top(state, &json!({"q": ""}));
    Ok(true)
}

/// Opens a saved conversation to go on with it.
async fn go_on(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> Result<(), String> {
    stop(ctx, payload, state).await?;
    task::forget(payload);
    let all: Vec<Chat> = chats::read(ctx, CHATS).await?;
    let chat = all.into_iter().find(|chat| chat.id == id).ok_or("This conversation no longer exists")?;
    chats::with(&chats::session(payload), |open| *open = chat);
    kit::push(state, ask_screen(""));
    Ok(())
}

async fn remove(ctx: &ExtensionContext, state: &Value, id: Option<String>) -> Result<bool, String> {
    let list = which(state);
    let title = match (list, &id) {
        (CHATS, Some(_)) => "Remove this conversation?",
        (CHATS, None) => "Remove all conversations?",
        (SAVED, Some(_)) => "Remove this answer from your collection?",
        (SAVED, None) => "Remove all saved answers?",
        (_, Some(_)) => "Remove this answer from your history?",
        (_, None) => "Clear the history?",
    };
    if !kit::confirm(ctx, title, "It is deleted from this computer. This cannot be undone.", "Remove").await? {
        return Ok(false);
    }
    chats::remove(ctx, list, id).await?;
    Ok(true)
}

/// The first screens. The settings can put the selected text into the question, and start with the
/// form for long questions.
async fn start(ctx: &ExtensionContext, payload: &Value, state: &mut Value) {
    if kit::key(payload, "apiKey", KEY).is_err() {
        return;
    }
    let text = if kit::checked(payload, "isAutoLoad") { kit::selection(ctx).await.unwrap_or_default() } else { String::new() };
    let text = text.trim();
    if kit::checked(payload, "isAutoFullInput") {
        kit::push(state, long_screen(text));
    } else {
        kit::change_top(state, &json!({"q": text}));
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(op, "extension:dispose-session" | "extension:run-command") {
        // Closing the command ends the answer; what has arrived is kept.
        let kept = stop(ctx, payload, state).await;
        chats::with(&chats::session(payload), |chat| *chat = Chat::default());
        if op == "extension:dispose-session" {
            task::forget(payload);
            return kept.map(|()| sdk::unchanged());
        }
    }
    let root = match command {
        "saved" => json!({"screen": "list", "list": SAVED, "q": ""}),
        "history" => json!({"screen": "list", "list": HISTORY, "q": ""}),
        "conversation" => json!({"screen": "list", "list": CHATS, "q": ""}),
        "model" => json!({"screen": "models", "q": "", "live": true}),
        _ => ask_screen(""),
    };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => {
            if op == "extension:run-command" && command == "ask" {
                start(ctx, payload, state).await;
            }
            return show(ctx, payload, state).await;
        }
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default();
    let session = chats::session(payload);
    let mut notice = None;
    match verb.as_str() {
        "send" => {
            let text = kit::query(state);
            send(ctx, payload, state, &text).await?;
        }
        "long" => {
            let text = kit::query(state);
            kit::push(state, long_screen(&text));
        }
        "send-long" => {
            let screen = kit::top(state);
            let (text, model) = (kit::entered(payload, &format!("question-{}", screen["n"])), kit::entered_line(payload, &format!("model-{}", screen["n"])));
            if text.is_empty() {
                return Err("Type a question first".into());
            }
            chats::with(&session, |chat| chat.model = model);
            kit::pop(state);
            send(ctx, payload, state, &text).await?;
        }
        "retry" => {
            let question = task::run(payload).map(|run| asked(&run.snapshot()).1.question).unwrap_or_default();
            // What was typed meanwhile stays.
            let typed = kit::query(state);
            send(ctx, payload, state, &question).await?;
            kit::change_top(state, &json!({"q": typed}));
        }
        "take-back" => take_back(payload, state),
        "stop" => stop(ctx, payload, state).await?,
        "model" => {
            let chosen = kit::chosen(payload).unwrap_or_default();
            chats::with(&session, |chat| chat.model = chosen);
        }
        "restart" => {
            if !restart(ctx, payload, state).await? {
                return Ok(sdk::unchanged());
            }
        }
        "copy-answer" => return ui::copy_text(ctx, &turn(ctx, payload, state, id).await?.answer, "Answer copied").await,
        "copy-question" => return ui::copy_text(ctx, &turn(ctx, payload, state, id).await?.question, "Question copied").await,
        "save-answer" => {
            chats::add(ctx, SAVED, turn(ctx, payload, state, id).await?).await?;
            notice = Some("Answer saved".to_owned());
        }
        "continue" => go_on(ctx, payload, state, id).await?,
        "pin" => chats::pin(ctx, id.to_owned()).await?,
        "remove" | "clear" => {
            if !remove(ctx, state, data.as_str().map(str::to_owned)).await? {
                return Ok(sdk::unchanged());
            }
        }
        _ => notice = models::act(ctx, &verb, &data, payload, state).await?,
    }
    let reply = show(ctx, payload, state).await?;
    Ok(match notice {
        Some(notice) => kit::say(reply, &notice),
        None => reply,
    })
}
