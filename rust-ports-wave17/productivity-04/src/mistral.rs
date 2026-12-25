//! Mistral: questions to the models of Mistral AI, with your own API key.
//!
//! An answer arrives in the background (`task`). A turn is saved when its answer is complete, or
//! when the user stopped it after some text had arrived.
use crate::{
    kit::{self, Panel, Step, View},
    task::{self, Fault, Phase, Run, Snapshot},
};
use api::Picture;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod api;

const STORE: &str = "conversations";
const LIST: &str = "items";
const SETTINGS: &str = "settings";
const MOST_CHATS: usize = 500;
const MOST_TURNS: usize = 200;
const MOST_BYTES: usize = 3_000_000;
/// The largest picture that is shown: the app takes views of up to 2 MB.
const MOST_SHOWN: usize = 1_300_000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Turn {
    id: String,
    question: String,
    answer: String,
    /// The name of the picture that was sent along.
    picture: String,
}

/// A conversation, with its oldest turn first.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Chat {
    id: String,
    title: String,
    created: i64,
    turns: Vec<Turn>,
}

// ---- What is kept ----

fn read(value: &Value) -> Chat {
    serde_json::from_value(value.clone()).unwrap_or_default()
}

async fn chat(ctx: &ExtensionContext, id: &str) -> Result<Chat, String> {
    let all = kit::read_list(ctx, STORE, LIST).await?;
    Ok(all.iter().find(|chat| chat["id"] == id).map(read).unwrap_or_default())
}

/// Adds a turn to its conversation, which moves to the front, and drops what is too old.
fn add_turn(all: &mut Vec<Value>, id: &str, turn: Turn) {
    let at = all.iter().position(|chat| chat["id"] == id);
    let mut chat = at.map(|at| read(&all.remove(at))).unwrap_or_default();
    if chat.id.is_empty() {
        chat = Chat { id: id.into(), title: kit::clip(&kit::line(&turn.question), 120), created: kit::now(), turns: vec![] };
    }
    // An answer that was stopped while it was being saved comes a second time.
    chat.turns.retain(|old| old.id != turn.id);
    chat.turns.push(turn);
    let extra = chat.turns.len().saturating_sub(MOST_TURNS);
    chat.turns.drain(..extra);
    all.insert(0, json!(chat));
    let mut bytes = 0;
    let fits = |chat: &Value| {
        bytes += chat.to_string().len();
        bytes <= MOST_BYTES
    };
    // The conversation in use always stays.
    let kept = all.iter().map(fits).take_while(|fits| *fits).count().clamp(1, MOST_CHATS);
    all.truncate(kept);
}

async fn save_turn(ctx: &ExtensionContext, chat: String, turn: Turn) -> Result<(), String> {
    kit::change_list(ctx, STORE, LIST, move |all| add_turn(all, &chat, turn)).await
}

async fn set(ctx: &ExtensionContext, name: &'static str, value: String) -> Result<(), String> {
    let change = move |saved: &mut Value| {
        if let Some(saved) = saved.as_object_mut() {
            saved.insert(name.into(), json!(value));
        }
        Ok(())
    };
    sdk::update_store(ctx, SETTINGS, change).await.map(|_| ()).map_err(|_| "Could not save the change on this computer".into())
}

/// The model that was used last, or the one from the settings.
async fn current_model(ctx: &ExtensionContext, payload: &Value) -> Result<&'static str, String> {
    let saved = sdk::read_store(ctx, SETTINGS).await?;
    Ok(api::model(saved["model"].as_str().unwrap_or(&kit::preference(payload, "defaultModel"))))
}

// ---- Pictures ----

/// The picture for the next question, and the one that went with the last. They are only in memory.
#[derive(Default)]
struct Pictures {
    next: Option<Arc<Picture>>,
    last: Option<Arc<Picture>>,
}

fn pictures<T>(payload: &Value, change: impl FnOnce(&mut Pictures) -> T) -> T {
    static ALL: OnceLock<Mutex<HashMap<String, Pictures>>> = OnceLock::new();
    let mut all = ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = change(all.entry(ui::text(payload, "sessionId").to_owned()).or_default());
    all.retain(|_, pictures| pictures.next.is_some() || pictures.last.is_some());
    result
}

async fn clipboard_picture(ctx: &ExtensionContext) -> Result<Picture, String> {
    let nothing = "There is no picture in the clipboard";
    let reply = ctx.host("host.clipboard.read", json!({"format": "image"})).await.map_err(|_| nothing)?;
    Picture::new("Clipboard", STANDARD.decode(ui::text(&reply, "data")).map_err(|_| nothing)?)
}

async fn chosen_picture(payload: &Value) -> Result<Picture, String> {
    let given = &payload["formValues"]["file"];
    let path = given.as_str().or_else(|| given[0].as_str()).filter(|path| !path.is_empty()).ok_or("Choose a picture")?;
    let path = std::path::PathBuf::from(path);
    let read = async {
        let size = tokio::fs::metadata(&path).await.ok()?.len();
        // A larger one is refused anyway, so it is not read.
        if size > 64 * 1024 * 1024 { Some(vec![]) } else { tokio::fs::read(&path).await.ok() }
    };
    let bytes = read.await.ok_or("This file could not be read")?;
    Picture::new(&path.file_name().unwrap_or_default().to_string_lossy(), bytes)
}

// ---- Asking ----

/// What the question that is being answered was about.
struct Asked {
    chat: String,
    turn: Turn,
}

fn asked(now: &Snapshot) -> Asked {
    Asked { chat: ui::text(&now.extra, "chat").to_owned(), turn: serde_json::from_value(now.extra["turn"].clone()).unwrap_or_default() }
}

async fn work(ctx: ExtensionContext, run: Arc<Run>, chat: Chat, turn: Turn, picture: Option<Arc<Picture>>, access: (String, &'static str, String)) -> Result<(), Fault> {
    let (key, model, system) = access;
    let question = api::Question { key: &key, model, system: &system, before: &chat.turns, text: &turn.question, picture: picture.as_deref() };
    api::answer(&ctx, &run, &question).await?;
    save_turn(&ctx, chat.id, Turn { answer: run.snapshot().text.trim().to_owned(), ..turn }).await?;
    Ok(())
}

/// Sends a question. From the first screen it starts a conversation.
async fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type a question first".into());
    }
    if task::run(payload).is_some_and(|run| run.working()) {
        return Err("An answer is still arriving. Wait for it, or stop it first.".into());
    }
    let key = kit::key(payload, "apiKey", "Mistral API key")?;
    let system = ui::text(&sdk::read_store(ctx, SETTINGS).await?, "prompt").to_owned();
    let (screen, picture) = (kit::top(state), pictures(payload, |all| all.next.clone()));
    let open = screen["screen"] == "chat";
    let id = if open { ui::text(&screen, "chat").to_owned() } else { kit::new_id()? };
    let mut chat = chat(ctx, &id).await?;
    chat.id.clone_from(&id);
    let model = api::fitting(current_model(ctx, payload).await?, picture.is_some());
    let name = picture.as_ref().map(|picture| picture.name.clone()).unwrap_or_default();
    let turn = Turn { id: kit::new_id()?, question: text.to_owned(), answer: String::new(), picture: name };
    let extra = json!({"chat": id, "turn": turn, "model": model});
    let run = task::start(ctx, payload, |ctx, run| work(ctx, run, chat, turn, picture, (key, model, system)))?;
    run.change(|now| now.extra = extra);
    pictures(payload, |all| all.last = all.next.take());
    kit::change_top(state, &json!({"q": ""}));
    if !open {
        kit::push(state, json!({"screen": "chat", "chat": id, "q": "", "live": true}));
    }
    Ok(())
}

/// Ends the answer. What has arrived is kept; without any text the question can be asked again.
async fn stop(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), String> {
    let Some(run) = task::run(payload) else { return Ok(()) };
    run.stop().await;
    let now = run.snapshot();
    if now.phase != Phase::Stopped {
        return Ok(());
    }
    let Asked { chat, turn } = asked(&now);
    let answer = now.text.trim();
    if answer.is_empty() {
        take_back(payload, state);
        return Ok(());
    }
    save_turn(ctx, chat, Turn { answer: format!("{answer}\n\n*Stopped*"), ..turn }).await
}

/// Puts the last question and its picture back into the search field.
fn take_back(payload: &Value, state: &mut Value) {
    if let Some(run) = task::run(payload).filter(|run| !run.working()) {
        kit::change_top(state, &json!({"q": asked(&run.snapshot()).turn.question}));
        pictures(payload, |all| all.next = all.next.take().or_else(|| all.last.take()));
        task::forget(payload);
    }
}

// ---- Screens ----

/// The contents of all code blocks.
fn code(answer: &str) -> String {
    let (mut blocks, mut open) = (vec![], None::<(String, Vec<&str>)>);
    for line in answer.lines() {
        let bare = line.trim_start();
        let mark: String = bare.chars().take_while(|c| *c == '`' || *c == '~').collect();
        match &mut open {
            Some((fence, _)) if mark.starts_with(fence.as_str()) && bare.trim_end() == mark => blocks.extend(open.take().map(|(_, lines)| lines.join("\n"))),
            Some((_, lines)) => lines.push(line),
            None if mark.len() >= 3 => open = Some((mark, vec![])),
            None => {}
        }
    }
    // An answer that was cut off has no end mark.
    blocks.extend(open.map(|(_, lines)| lines.join("\n")));
    blocks.join("\n\n")
}

fn turn_markdown(turn: &Turn, answer: &str, room: usize) -> String {
    let picture = if turn.picture.is_empty() { String::new() } else { format!("📎 {}\n\n", ui::escape_markdown(&turn.picture)) };
    format!("**You**\n\n{picture}{}\n\n---\n\n**Mistral**\n\n{answer}", kit::plain(&kit::clip(&turn.question, room / 4)))
}

/// The actions for the clipboard and pictures, which every place with a question has.
fn helpers(view: &mut View, picture: Option<&Picture>) -> Vec<String> {
    let mut actions = vec![];
    if picture.is_some() {
        actions.push(view.act("Quick Look", "push", json!({"screen": "picture"})));
        actions.push(view.act("Clear Image", "clear-picture", Value::Null));
    }
    actions.push(view.act("Use Clipboard Text", "clipboard-text", Value::Null));
    actions.push(view.act("Use Clipboard Image", "clipboard-picture", Value::Null));
    actions.push(view.act("Choose Image", "push", json!({"screen": "file"})));
    actions
}

fn ask_view(state: &mut Value, payload: &Value, model: &'static str) -> Value {
    let (mut view, picture) = (View::default(), pictures(payload, |all| all.next.clone()));
    let mut actions = vec![view.act("Ask Mistral", "send", Value::Null)];
    if let Some(run) = task::run(payload).filter(|run| run.working()) {
        let chat = asked(&run.snapshot()).chat;
        actions.push(view.act("Show Current Answer", "push", json!({"screen": "chat", "chat": chat, "q": "", "live": true})));
    }
    actions.extend(helpers(&mut view, picture.as_deref()));
    let used = api::name(api::fitting(model, picture.is_some()));
    let mut text = format!("# Ask Mistral\n\nThe answer comes from **{used}**. Type a question and press Enter.");
    if let Some(picture) = &picture {
        text += &format!("\n\n📎 {} goes with the question.", ui::escape_markdown(&picture.name));
        if used != api::name(model) {
            text += &format!(" {} cannot see pictures.", api::name(model));
        }
    }
    let mut row = kit::row("ask", "Ask Question", "", "💬", &[], &actions);
    kit::aside(&mut row, &text, vec![]);
    let menu = kit::menu(&mut view, "Model", model, "model", &api::MODELS);
    let props = json!({"searchBarPlaceholder": "Ask Mistral anything", "searchBarAccessory": menu, "isShowingDetail": true});
    kit::finish(state, view, "Ask Mistral", ui::node("List", props, vec![row]))
}

fn chat_view(state: &mut Value, payload: &Value, model: &'static str, now: Option<Snapshot>, chat: &Chat) -> Value {
    let (mut view, picture) = (View::default(), pictures(payload, |all| all.next.clone()));
    let now = now.filter(|now| asked(now).chat == ui::text(&kit::top(state), "chat"));
    let now = now.filter(|now| !matches!(now.phase, Phase::Done | Phase::Stopped));
    let live = now.as_ref().map(|now| (now, asked(now).turn)).filter(|(_, turn)| chat.turns.iter().all(|old| old.id != turn.id));
    let send = view.act("Send Message", "send", Value::Null);
    let room = kit::room(chat.turns.len() + 1);
    let mut rows = vec![];
    if let Some((now, turn)) = &live {
        let text = kit::answer_markdown(&kit::clip(now.text.trim(), room));
        let (mut actions, status, below) = match &now.phase {
            Phase::Failed(fault) => {
                let mut actions = vec![view.act("Try Again", "retry", Value::Null), view.act("Edit Question", "edit", Value::Null)];
                if fault.key {
                    actions.insert(0, view.act("Open Settings", "settings", Value::Null));
                }
                (actions, "Failed", format!("**The question was not answered**\n\n{}", ui::escape_markdown(&fault.text)))
            }
            _ => (vec![view.act("Stop", "stop", Value::Null)], "Answering", if text.is_empty() { "*Thinking…*".into() } else { String::new() }),
        };
        actions.extend(helpers(&mut view, picture.as_deref()));
        let used = api::name(ui::text(&now.extra, "model"));
        let mut row = kit::row(&turn.id, &kit::line(&turn.question), &format!("Message {}", chat.turns.len() + 1), "💬", &[status, used], &actions);
        kit::aside(&mut row, &turn_markdown(turn, &format!("{text}\n\n{below}"), room), vec![]);
        rows.push(row);
    }
    for (number, turn) in chat.turns.iter().enumerate().rev().take(kit::MAX_ROWS) {
        let mut actions = vec![send.clone()];
        actions.push(view.act("Copy Response", "copy-answer", turn.id.as_str()));
        actions.push(view.act("Copy Code", "copy-code", turn.id.as_str()));
        actions.extend(helpers(&mut view, picture.as_deref()));
        let mut row = kit::row(&turn.id, &kit::line(&turn.question), &format!("Message {}", number + 1), "💬", &[], &actions);
        let answer = kit::answer_markdown(&kit::clip(&turn.answer, room));
        kit::aside(&mut row, &turn_markdown(turn, &answer, room), vec![]);
        rows.push(row);
    }
    if rows.is_empty() {
        let mut row = kit::row("ask", "Send Message", "", "💬", &[], &[send]);
        kit::aside(&mut row, "Type your question again, or change it, and press Enter.", vec![]);
        rows.push(row);
    }
    let menu = kit::menu(&mut view, "Model", model, "model", &api::MODELS);
    let hint = if picture.is_some() { "📎 Image attached. Type your message" } else { "Type your message" };
    let busy = live.is_some_and(|(now, _)| now.phase == Phase::Working);
    let props = json!({"searchBarPlaceholder": hint, "searchBarAccessory": menu, "isShowingDetail": true, "isLoading": busy});
    let title = if chat.title.is_empty() { "Ask Mistral" } else { &chat.title };
    kit::finish(state, view, title, ui::node("List", props, rows))
}

fn list_view(state: &mut Value, all: &[Value]) -> Value {
    let (mut view, query) = (View::default(), kit::query(state));
    if all.is_empty() {
        return kit::notice(state, view, "No Conversations Yet", "What you ask Mistral appears here.", &[]);
    }
    let mut rows = vec![];
    for chat in all.iter().map(read).filter(|chat| kit::matches(&query, &[&chat.title])).take(kit::MAX_ROWS) {
        let id = chat.id.as_str();
        let actions = [
            view.act("Continue Conversation", "push", json!({"screen": "chat", "chat": id, "q": "", "live": true})),
            view.danger("Delete Conversation", "delete", id),
        ];
        rows.push(kit::row(id, &chat.title, &kit::local_time(chat.created), "💬", &[&kit::count(chat.turns.len(), "message")], &actions));
    }
    if rows.is_empty() {
        return kit::notice(state, view, "No Matching Conversations", "Try another word.", &[]);
    }
    kit::finish(state, view, "Conversations", ui::node("List", json!({"searchBarPlaceholder": "Search a conversation"}), rows))
}

fn picture_view(state: &mut Value, picture: Option<&Picture>) -> Value {
    let mut view = View::default();
    let actions = [view.act("Clear Image", "clear-picture", Value::Null)];
    let markdown = match picture {
        Some(picture) if picture.size() <= MOST_SHOWN => format!("![Preview]({})", picture.address()),
        Some(picture) => format!("**{}** is too large for a preview. It is sent anyway.", ui::escape_markdown(&picture.name)),
        None => "There is no picture.".into(),
    };
    kit::finish(state, view, "Image", kit::detail(&markdown, vec![], &actions))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let screen = kit::top(state);
    let name = ui::text(&screen, "screen");
    if matches!(name, "ask" | "chat") {
        if let Err(reason) = kit::key(payload, "apiKey", "Mistral API key") {
            return Ok(kit::needs_settings(state, &reason, "You can create a key at console.mistral.ai."));
        }
    }
    match name {
        "ask" => Ok(ask_view(state, payload, current_model(ctx, payload).await?)),
        "chat" => {
            // Before the saved turns: an answer that is completed in between is then in both, and not in neither.
            let now = task::run(payload).map(|run| run.snapshot());
            let chat = chat(ctx, ui::text(&screen, "chat")).await?;
            Ok(chat_view(state, payload, current_model(ctx, payload).await?, now, &chat))
        }
        "picture" => Ok(picture_view(state, pictures(payload, |all| all.next.clone()).as_deref())),
        "file" => {
            let mut view = View::default();
            let actions = [view.send("Use Image", "picture", Value::Null)];
            let picker = json!({"id": "file", "title": "Image", "allowMultipleSelection": false, "canChooseDirectories": false, "canChooseFiles": true});
            let fields = vec![ui::node("Form.FilePicker", picker, vec![]), kit::remark("", "PNG, JPEG, WebP or GIF, up to 10 MB.")];
            Ok(kit::finish(state, view, "Choose Image", kit::form(&actions, fields)))
        }
        "prompt" => {
            let saved = sdk::read_store(ctx, SETTINGS).await?;
            let mut view = View::default();
            let actions = [view.send("Save System Prompt", "save-prompt", Value::Null)];
            let hint = "Instructions for Mistral that go with every question";
            let fields = vec![kit::field("TextArea", "systemPrompt", "System Prompt", ui::text(&saved, "prompt"), hint)];
            Ok(kit::finish(state, view, "System Prompt", kit::form(&actions, fields)))
        }
        _ => {
            let all = kit::read_list(ctx, STORE, LIST).await?;
            Ok(list_view(state, &all))
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        pictures(payload, |all| *all = Pictures::default());
    }
    let root = match command {
        "conversations" => json!({"screen": "list", "q": ""}),
        "system-prompt" => json!({"screen": "prompt"}),
        _ => json!({"screen": "ask", "q": ""}),
    };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(ctx, payload, state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    let id = data.as_str().unwrap_or_default().to_owned();
    match verb.as_str() {
        "send" => {
            let text = kit::query(state);
            send(ctx, payload, state, &text).await?;
        }
        "retry" => {
            let question = task::run(payload).map(|run| asked(&run.snapshot()).turn.question).unwrap_or_default();
            pictures(payload, |all| all.next = all.next.take().or_else(|| all.last.take()));
            let typed = kit::query(state);
            send(ctx, payload, state, &question).await?;
            // What was typed meanwhile stays.
            kit::change_top(state, &json!({"q": typed}));
        }
        "edit" => take_back(payload, state),
        "stop" => stop(ctx, payload, state).await?,
        "model" => set(ctx, "model", api::model(&kit::chosen(payload).unwrap_or_default()).to_owned()).await?,
        "clipboard-text" => {
            let text = kit::clipboard_text(ctx).await.ok_or("There is no text in the clipboard")?;
            kit::change_top(state, &json!({"q": ui::bounded(text.trim(), 20_000)}));
        }
        "clipboard-picture" => {
            let picture = clipboard_picture(ctx).await?;
            pictures(payload, |all| all.next = Some(Arc::new(picture)));
        }
        "picture" => {
            let picture = chosen_picture(payload).await?;
            pictures(payload, |all| all.next = Some(Arc::new(picture)));
            kit::pop(state);
        }
        "clear-picture" => {
            pictures(payload, |all| all.next = None);
            if kit::top(state)["screen"] == "picture" {
                kit::pop(state);
            }
            return Ok(kit::say(show(ctx, payload, state).await?, "Image cleared"));
        }
        "copy-answer" | "copy-code" => {
            let chat = chat(ctx, ui::text(&kit::top(state), "chat")).await?;
            let answer = chat.turns.into_iter().find(|turn| turn.id == id).ok_or("This answer no longer exists")?.answer;
            if verb == "copy-answer" {
                return ui::copy_text(ctx, &answer, "Response copied").await;
            }
            let code = code(&answer);
            if code.trim().is_empty() {
                return Err("There is no code in this answer".into());
            }
            return ui::copy_text(ctx, &code, "Code copied").await;
        }
        "delete" => {
            if !kit::confirm(ctx, "Delete this conversation?", "It is removed from this computer.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            kit::change_list(ctx, STORE, LIST, move |all| all.retain(|chat| chat["id"] != id.as_str())).await?;
        }
        "save-prompt" => {
            set(ctx, "prompt", kit::entered(payload, "systemPrompt")).await?;
            return Ok(ui::toast("System prompt saved", "", true));
        }
        _ => {}
    }
    show(ctx, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(id: &str, size: usize) -> Turn {
        Turn { id: id.into(), question: "Вопрос".into(), answer: "я".repeat(size), picture: String::new() }
    }

    #[test]
    fn storage_is_bounded() {
        let mut all = vec![];
        for number in 0..MOST_CHATS + 5 {
            add_turn(&mut all, &number.to_string(), turn("t", 1));
        }
        assert_eq!((all.len(), ui::text(&all[0], "id"), ui::text(&all[0], "title")), (MOST_CHATS, "504", "Вопрос"));
        for number in 0..MOST_TURNS + 5 {
            add_turn(&mut all, "300", turn(&number.to_string(), 1));
        }
        assert_eq!((ui::text(&all[0], "id"), read(&all[0]).turns.len()), ("300", MOST_TURNS));
        add_turn(&mut all, "300", turn("204", 5));
        assert_eq!(read(&all[0]).turns.len(), MOST_TURNS);
        add_turn(&mut all, "big", turn("t", MOST_BYTES));
        assert_eq!(all.len(), 1);
        let mut damaged = vec![json!("x"), json!({"id": "a", "turns": 5})];
        add_turn(&mut damaged, "a", turn("t", 1));
        assert_eq!(read(&damaged[0]).turns.len(), 1);
    }

    #[test]
    fn code_is_taken_out() {
        assert_eq!(code("a\n```rust\nlet x;\n```\nb\n~~~~\n```\n~~~~"), "let x;\n\n```");
        assert_eq!((code("no `code`"), code("```\ncut")), (String::new(), "cut".into()));
    }

    #[test]
    fn a_question_is_shown_as_text() {
        let turn = Turn { question: "a*b".into(), picture: "фото.png".into(), ..Turn::default() };
        let shown = turn_markdown(&turn, "да", 1000);
        assert!(shown.contains("a\\*b") && shown.contains("📎 фото") && shown.ends_with("да"), "{shown}");
    }
}
