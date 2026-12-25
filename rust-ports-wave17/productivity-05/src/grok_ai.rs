//! Grok AI: conversations with the models of xAI, with your own API key.
//!
//! An answer arrives in the background (`task`). A turn is kept when its answer is complete, or
//! when it was stopped after some text had arrived.
use crate::{
    kit::{self, Panel, Step, View},
    speech,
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

const KEY: &str = "xAI API key";

fn ask_screen() -> Value {
    json!({"screen": "ask", "q": "", "live": true})
}

// ---- Asking ----

/// The question that is being answered, and the conversation it belongs to.
fn asked(now: &Snapshot) -> (String, Turn) {
    (ui::text(&now.extra, "chat").to_owned(), serde_json::from_value(now.extra["turn"].clone()).unwrap_or_default())
}

/// What the settings want to be kept: the history, and every conversation.
fn keeps(payload: &Value) -> (bool, bool) {
    (!kit::checked(payload, "isHistoryPaused"), kit::checked(payload, "isAutoSaveConversation"))
}

struct Job {
    session: String,
    key: String,
    model: Model,
    chat: Chat,
    turn: Turn,
    stream: bool,
    keeps: (bool, bool),
}

async fn work(ctx: ExtensionContext, run: Arc<Run>, job: Job) -> Result<(), Fault> {
    let question = api::Question { key: &job.key, model: &job.model, before: &job.chat.turns, text: &job.turn.question, stream: job.stream };
    api::answer(&ctx, &run, &question).await?;
    let turn = Turn { answer: run.snapshot().text.trim().to_owned(), ..job.turn };
    let (history, auto) = job.keeps;
    chats::finish(&ctx, &job.session, &job.chat.id, turn, history, auto).await?;
    Ok(())
}

/// Sends a question. Without a text the form for a long question opens.
async fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        kit::push(state, json!({"screen": "form", "n": kit::now(), "text": ""}));
        return Ok(());
    }
    if task::run(payload).is_some_and(|run| run.working()) {
        return Err("An answer is still arriving. Wait for it, or stop it first.".into());
    }
    let key = kit::key(payload, "apiKey", KEY)?;
    let (session, new) = (chats::session(payload), kit::new_id()?);
    let chat = chats::with(&session, |chat| {
        if chat.id.is_empty() {
            chat.id = new;
        }
        chat.clone()
    });
    let model = models::find(&models::all(ctx).await?, &chat.model);
    let turn = Turn { id: kit::new_id()?, question: text.to_owned(), answer: String::new(), created: kit::now() };
    let extra = json!({"chat": chat.id, "turn": turn});
    let job = Job { session, key, model, chat, turn, stream: kit::checked(payload, "useStream"), keeps: keeps(payload) };
    let run = task::start(ctx, payload, |ctx, run| work(ctx, run, job))?;
    run.change(|now| now.extra = extra);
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
    let (history, auto) = keeps(payload);
    let turn = Turn { answer: format!("{answer}\n\n*Stopped*"), ..turn };
    chats::finish(ctx, &chats::session(payload), &chat, turn, history, auto).await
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

fn speech_action(view: &mut View, verb: &str, id: &str) -> String {
    if speech::speaking() { view.act("Stop Speaking", "quiet", Value::Null) } else { view.act("Speak Answer", verb, id) }
}

fn model_menu(view: &mut View, all: &[Model], chosen: &str) -> Value {
    let options: Vec<(&str, &str)> = all.iter().map(|model| (model.id.as_str(), model.name.as_str())).collect();
    kit::menu(view, "Model", chosen, "model", &options)
}

fn ask_view(state: &mut Value, payload: &Value, all: &[Model], now: Option<Snapshot>, chat: &Chat) -> Value {
    let mut view = View::default();
    let model = models::find(all, &chat.model);
    let now = now.filter(|now| asked(now).0 == chat.id && matches!(now.phase, Phase::Working | Phase::Failed(_)));
    let room = kit::room(chat.turns.len() + 1);
    let answer = view.act("Get Answer", "send", Value::Null);
    let long = view.act("Write a Long Question", "long", Value::Null);
    let settings = view.act("Open Settings", "settings", Value::Null);
    let (mut rows, mut busy, mut unsaved) = (vec![], false, String::new());
    if let Some(now) = &now {
        let turn = asked(now).1;
        let text = kit::answer_markdown(&kit::clip(now.text.trim(), room));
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
    let savable = !keeps(payload).1 && !chat.kept;
    for (number, turn) in chat.turns.iter().enumerate().rev().take(kit::MAX_ROWS) {
        let id = turn.id.as_str();
        let mut actions = vec![answer.clone(), view.act("Copy Answer", "copy-answer", id), view.act("Copy Question", "copy-question", id), view.act("Save Answer", "save-answer", id)];
        if savable {
            actions.push(view.act("Save Conversation", "save-chat", Value::Null));
        }
        actions.push(speech_action(&mut view, "speak", id));
        actions.push(long.clone());
        actions.push(view.act("Start New Conversation", "restart", Value::Null));
        actions.push(settings.clone());
        let mut row = kit::row(id, &kit::line(&turn.question), "", "💬", &[&format!("#{}", number + 1)], &actions);
        let mut text = turn_markdown(&turn.question, &kit::answer_markdown(&kit::clip(&turn.answer, room)), room);
        if number + 1 == chat.turns.len() {
            text += &unsaved;
        }
        kit::aside(&mut row, &text, vec![]);
        rows.push(row);
    }
    if rows.is_empty() {
        let mut row = kit::row("ask", "Ask Grok", "", "💬", &[], &[answer, long, settings]);
        let text = format!("# Ask Grok\n\nType a question and press Enter. The answer comes from **{}** ({}).", ui::escape_markdown(&kit::line(&model.name)), ui::escape_markdown(&model.option));
        kit::aside(&mut row, &text, vec![]);
        rows.push(row);
    }
    let menu = model_menu(&mut view, all, &model.id);
    let hint = if chat.turns.is_empty() { "Ask Grok a question" } else { "Ask Grok another question" };
    let props = json!({"searchBarPlaceholder": hint, "searchBarAccessory": menu, "isShowingDetail": true, "isLoading": busy});
    kit::finish(state, view, "Ask Grok", ui::node("List", props, rows))
}

fn long_form(state: &mut Value, all: &[Model], chosen: &str) -> Value {
    let (mut view, screen) = (View::default(), kit::top(state));
    let n = screen["n"].as_i64().unwrap_or_default();
    let actions = [view.send("Ask Grok", "send-long", Value::Null)];
    let options: Vec<(&str, &str)> = all.iter().map(|model| (model.id.as_str(), model.name.as_str())).collect();
    let fields = vec![
        kit::field("TextArea", &format!("question-{n}"), "Question", ui::text(&screen, "text"), "Ask Grok a question"),
        kit::choice(&format!("model-{n}"), "Model", &models::find(all, chosen).id, &options),
    ];
    kit::finish(state, view, "Ask Grok", kit::form(&actions, fields))
}

/// The three lists of the command History.
const LISTS: [(&str, &str); 3] = [(HISTORY, "Recent Answers"), (SAVED, "Saved Answers"), (CHATS, "Conversations")];

fn which(state: &Value) -> &'static str {
    let chosen = kit::top(state);
    LISTS.iter().find(|(id, _)| *id == ui::text(&chosen, "list")).map_or(HISTORY, |(id, _)| id)
}

fn answer_rows(view: &mut View, state: &Value, turns: &[Turn], list: &str) -> Vec<Value> {
    let query = kit::query(state);
    let found: Vec<&Turn> = turns.iter().filter(|turn| kit::matches(&query, &[&turn.question, &turn.answer])).take(kit::MAX_ROWS).collect();
    let room = kit::room(found.len());
    let mut rows = vec![];
    for turn in found {
        let id = turn.id.as_str();
        let mut actions = vec![view.act("Copy Answer", "copy-answer", id), view.act("Copy Question", "copy-question", id)];
        if list == HISTORY {
            actions.push(view.act("Save Answer", "save-answer", id));
        }
        actions.push(speech_action(view, "speak", id));
        actions.push(view.danger("Remove", "remove", id));
        actions.push(view.danger("Remove All", "clear", Value::Null));
        let date = kit::clip(&kit::local_time(turn.created), 16);
        let mut row = kit::row(id, &kit::line(&turn.question), "", "💬", &[&date], &actions);
        kit::aside(&mut row, &turn_markdown(&turn.question, &kit::answer_markdown(&kit::clip(&turn.answer, room)), room), vec![]);
        rows.push(row);
    }
    rows
}

fn chat_rows(view: &mut View, state: &Value, all: &[Chat]) -> Vec<Value> {
    let query = kit::query(state);
    let fits = |chat: &&Chat| chat.turns.iter().any(|turn| kit::matches(&query, &[&turn.question, &turn.answer]));
    let found: Vec<&Chat> = all.iter().filter(fits).take(kit::MAX_ROWS).collect();
    let room = kit::room(found.len());
    let mut rows = vec![];
    for chat in found {
        let id = chat.id.as_str();
        let actions = [view.act("Continue Conversation", "continue", id), view.danger("Remove", "remove", id), view.danger("Remove All", "clear", Value::Null)];
        let mut row = kit::row(id, &kit::line(chat.title()), &kit::local_time(chat.updated), "💬", &[&kit::count(chat.turns.len(), "answer")], &actions);
        let part = (room / chat.turns.len().max(1)).min(1500);
        let text = |turn: &Turn| format!("**{}**\n\n{}", ui::escape_markdown(&kit::line(&turn.question)), kit::answer_markdown(&kit::clip(&turn.answer, part)));
        kit::aside(&mut row, &chat.turns.iter().rev().take(room / 400).map(text).collect::<Vec<_>>().join("\n\n---\n\n"), vec![]);
        rows.push(row);
    }
    rows
}

async fn history_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let (mut view, list) = (View::default(), which(state));
    let rows = if list == CHATS { chat_rows(&mut view, state, &chats::read(ctx, list).await?) } else { answer_rows(&mut view, state, &chats::read(ctx, list).await?, list) };
    let menu = kit::menu(&mut view, "List", list, "list", &LISTS);
    let title = LISTS.iter().find(|(id, _)| *id == list).map_or("History", |(_, title)| title);
    let mut props = json!({"searchBarPlaceholder": "Search questions and answers", "searchBarAccessory": menu});
    if rows.is_empty() {
        let (title, text) = match list {
            _ if !kit::query(state).trim().is_empty() => ("No Matches", "Try another word."),
            SAVED => ("No Saved Answers", "Use the action Save Answer to keep one here."),
            CHATS => ("No Conversations", "Conversations with Grok appear here."),
            _ => ("No History", "Your questions to Grok appear here."),
        };
        return Ok(kit::finish(state, view, "History", ui::node("List", props, vec![ui::empty("List.EmptyView", title, text, &[])])));
    }
    if let Some(props) = props.as_object_mut() {
        props.insert("isShowingDetail".into(), json!(true));
    }
    Ok(kit::finish(state, view, title, ui::node("List", props, rows)))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let screen = kit::top(state);
    let name = ui::text(&screen, "screen");
    if name == "ask" {
        if let Err(reason) = kit::key(payload, "apiKey", KEY) {
            return Ok(kit::needs_settings(state, &reason, "You can create a key at console.x.ai."));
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
            Ok(if name == "form" { long_form(state, &all, &chat.model) } else { ask_view(state, payload, &all, now, &chat) })
        }
        "models" => models::list(ctx, state).await,
        "model" => models::form(ctx, state).await,
        "library" => models::library(state).await,
        "import" => Ok(models::import_form(state)),
        _ => history_view(ctx, state).await,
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

/// Starts an empty conversation. Asks only when something would be lost.
async fn restart(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<bool, String> {
    let session = chats::session(payload);
    let lost = chats::with(&session, |chat| !chat.kept && !chat.turns.is_empty()) && !keeps(payload).1;
    if lost && !kit::confirm(ctx, "Start a new conversation?", "This conversation is not saved. It will be gone.", "Start New").await? {
        return Ok(false);
    }
    stop(ctx, payload, state).await?;
    task::forget(payload);
    chats::with(&session, |chat| *chat = Chat { model: chat.model.clone(), ..Chat::default() });
    kit::change_top(state, &json!({"q": ""}));
    Ok(true)
}

/// Opens a saved conversation to go on with it.
async fn go_on(ctx: &ExtensionContext, payload: &Value, state: &mut Value, id: &str) -> Result<(), String> {
    stop(ctx, payload, state).await?;
    task::forget(payload);
    let all: Vec<Chat> = chats::read(ctx, CHATS).await?;
    let chat = all.into_iter().find(|chat| chat.id == id).ok_or("This conversation no longer exists")?;
    chats::with(&chats::session(payload), |open| *open = Chat { kept: true, ..chat });
    kit::push(state, ask_screen());
    Ok(())
}

async fn remove(ctx: &ExtensionContext, state: &Value, id: Option<String>) -> Result<bool, String> {
    let list = which(state);
    let title = match (list, &id) {
        (CHATS, Some(_)) => "Remove this conversation?",
        (CHATS, None) => "Remove all conversations?",
        (_, Some(_)) => "Remove this answer?",
        (SAVED, None) => "Remove all saved answers?",
        (_, None) => "Clear the history?",
    };
    if !kit::confirm(ctx, title, "It is deleted from this computer. This cannot be undone.", "Remove").await? {
        return Ok(false);
    }
    chats::remove(ctx, list, id).await?;
    Ok(true)
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if matches!(op, "extension:dispose-session" | "extension:run-command") {
        // Closing the command ends the answer; what has arrived is kept.
        let kept = stop(ctx, payload, state).await;
        let _ = speech::stop().await;
        chats::with(&chats::session(payload), |chat| *chat = Chat::default());
        if op == "extension:dispose-session" {
            task::forget(payload);
            return kept.map(|()| sdk::unchanged());
        }
    }
    let root = match command {
        "history" => json!({"screen": "history", "list": HISTORY, "q": "", "live": true}),
        "model" => json!({"screen": "models", "q": "", "live": true}),
        _ => ask_screen(),
    };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, payload, state).await,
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
            kit::push(state, json!({"screen": "form", "n": kit::now(), "text": text}));
        }
        "send-long" => {
            let n = kit::top(state)["n"].as_i64().unwrap_or_default();
            let (text, model) = (kit::entered(payload, &format!("question-{n}")), kit::entered_line(payload, &format!("model-{n}")));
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
            chats::add(ctx, SAVED, json!(turn(ctx, payload, state, id).await?)).await?;
            notice = Some("Answer saved".to_owned());
        }
        "save-chat" => {
            chats::add(ctx, CHATS, json!(chats::with(&session, |chat| chat.clone()))).await?;
            chats::with(&session, |chat| chat.kept = true);
            notice = Some("Conversation saved".to_owned());
        }
        "speak" => speech::start(ctx, &turn(ctx, payload, state, id).await?.answer).await?,
        "quiet" => speech::stop().await?,
        "list" => {
            let list = kit::chosen(payload).unwrap_or_default();
            kit::change_top(state, &json!({"list": list}));
        }
        "continue" => go_on(ctx, payload, state, id).await?,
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
