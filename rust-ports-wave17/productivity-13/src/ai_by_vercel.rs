//! AI by Vercel: conversations with models of the Vercel AI Gateway, with your own API key, and one
//! question to several models at once.
//!
//! A conversation is saved with every finished answer. A question without an answer stays on the
//! screen, where it can be sent again or changed.
use crate::{
    kit::{self, Panel, Step, View},
    task::{self, Fault, Phase, Run, Snapshot},
};
use gateway::Access;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod compare;
mod gateway;

const CHATS: &str = "conversations";
/// The models that were chosen last.
const LOOK: &str = "look";
const HINT: &str = "You can list your favourite models in the extension settings. All names are at vercel.com/ai-gateway/models.";
const MOST_CHATS: usize = 1000;
const MOST_BYTES: usize = 4_000_000;

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Message {
    role: String,
    content: String,
}

/// A conversation, oldest message first.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Talk {
    id: String,
    title: String,
    messages: Vec<Message>,
    timestamp: i64,
    model: String,
}

impl Talk {
    /// Questions with their answers, oldest first.
    fn pairs(&self) -> Vec<(&str, &str)> {
        let pairs = self.messages.windows(2).filter(|two| two[0].role == "user" && two[1].role == "assistant");
        pairs.map(|two| (two[0].content.as_str(), two[1].content.as_str())).collect()
    }

    fn copy(&self) -> String {
        self.messages.iter().map(|message| format!("{}: {}", message.role, message.content)).collect::<Vec<_>>().join("\n\n")
    }
}

async fn talks(ctx: &ExtensionContext) -> Result<Vec<Talk>, String> {
    let mut all: Vec<Talk> = kit::read_list(ctx, CHATS).await?.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect();
    all.retain(|talk| !talk.id.is_empty());
    Ok(all)
}

async fn talk(ctx: &ExtensionContext, id: &str) -> Result<Option<Talk>, String> {
    Ok(talks(ctx).await?.into_iter().find(|talk| talk.id == id))
}

/// Adds a question and its answer to what the file has. Another window may have gone on with the
/// same conversation meanwhile.
fn put(rows: &mut Vec<Value>, talk: Talk, question: String, answer: String) {
    let at = rows.iter().position(|row| row["id"] == talk.id.as_str());
    let known = at.and_then(|at| serde_json::from_value::<Talk>(rows[at].clone()).ok());
    let mut whole = known.unwrap_or(talk);
    whole.messages.push(Message { role: "user".into(), content: question });
    whole.messages.push(Message { role: "assistant".into(), content: answer });
    whole.timestamp = kit::now();
    // A conversation keeps its place, as in the original. New ones come first.
    match at {
        Some(at) => rows[at] = json!(whole),
        None => rows.insert(0, json!(whole)),
    }
    let mut bytes: usize = rows.iter().map(|row| row.to_string().len()).sum();
    while rows.len() > 1 && (rows.len() > MOST_CHATS || bytes > MOST_BYTES) {
        let last = rows.len() - 1;
        let oldest = if rows[last]["id"] == whole.id.as_str() { last - 1 } else { last };
        bytes -= rows.remove(oldest).to_string().len();
    }
}

async fn save(ctx: &ExtensionContext, talk: Talk, question: String, answer: String) -> Result<(), String> {
    kit::change_list(ctx, CHATS, move |rows| {
        put(rows, talk, question, answer);
        Ok(())
    })
    .await
}

/// Saves an answer unless it is already the last one of its conversation.
async fn save_once(ctx: &ExtensionContext, talk: Talk, question: String, answer: String) -> Result<(), String> {
    let known = self::talk(ctx, &talk.id).await?;
    let there = known.is_some_and(|known| known.pairs().last() == Some(&(question.as_str(), answer.as_str())));
    if there { Ok(()) } else { save(ctx, talk, question, answer).await }
}

// ---- Asking ----

/// The conversation, the question and the model of the running or failed answer.
struct Asked {
    talk: Talk,
    question: String,
    model: String,
}

fn asked(now: &Snapshot) -> Asked {
    Asked {
        talk: serde_json::from_value(now.extra["talk"].clone()).unwrap_or_default(),
        question: ui::text(&now.extra, "question").to_owned(),
        model: ui::text(&now.extra, "model").to_owned(),
    }
}

/// The answer that is still open: it is arriving, or it has failed.
fn open(payload: &Value) -> Option<(Snapshot, Asked)> {
    let now = task::run(payload)?.snapshot();
    let asked = asked(&now);
    (matches!(now.phase, Phase::Working | Phase::Failed(_)) && !asked.talk.id.is_empty()).then_some((now, asked))
}

async fn work(ctx: ExtensionContext, run: Arc<Run>, access: Access, asked: Asked) -> Result<(), Fault> {
    let mut messages = asked.talk.messages.clone();
    messages.push(Message { role: "user".into(), content: asked.question.clone() });
    gateway::ask(&ctx, &access, &asked.model, &messages, |text| run.append(text)).await?;
    // From here on only saving can fail. Then it is enough to save again.
    run.change(|now| {
        if let Some(extra) = now.extra.as_object_mut() {
            extra.insert("answered".into(), json!(true));
        }
    });
    let answer = run.snapshot().text.trim().to_owned();
    Ok(save(&ctx, asked.talk, asked.question, answer).await?)
}

/// Sends a question. An empty `id` starts a new conversation.
async fn send(ctx: &ExtensionContext, payload: &Value, id: &str, question: &str, model: &str) -> Result<String, String> {
    if question.is_empty() {
        return Err("Enter a question".into());
    }
    if task::run(payload).is_some_and(|run| run.working()) {
        return Err("An answer is still arriving. Wait for it, or stop it first.".into());
    }
    let access = Access::read(payload)?;
    let known = if id.is_empty() { None } else { talk(ctx, id).await? };
    let fresh = || Ok::<_, String>(Talk { id: if id.is_empty() { kit::new_id()? } else { id.to_owned() }, title: question.to_owned(), model: model.to_owned(), ..Talk::default() });
    let talk = match known {
        Some(talk) => talk,
        None => fresh()?,
    };
    let id = talk.id.clone();
    let extra = json!({"talk": talk, "question": question, "model": model});
    let asked = Asked { talk, question: question.to_owned(), model: model.to_owned() };
    task::start(ctx, payload, extra, |ctx, run| work(ctx, run, access, asked))?;
    Ok(id)
}

/// Ends the answer and keeps what has arrived.
async fn stop(ctx: &ExtensionContext, payload: &Value) -> Result<(), String> {
    let Some(run) = task::run(payload) else { return Ok(()) };
    if !run.stop().await {
        return Ok(());
    }
    let now = run.snapshot();
    let (asked, answer) = (asked(&now), now.text.trim());
    if now.phase != Phase::Stopped || asked.talk.id.is_empty() {
        return Ok(());
    }
    if answer.is_empty() {
        // The question stays on the screen.
        run.change(|now| now.phase = Phase::Failed("You stopped the answer.".into()));
        return Ok(());
    }
    if now.extra["answered"] == true {
        // It was complete and only being saved, which may have worked.
        return save_once(ctx, asked.talk, asked.question, answer.to_owned()).await;
    }
    save(ctx, asked.talk, asked.question, format!("{answer}\n\n*Stopped*")).await
}

// ---- Screens ----

fn chats_screen() -> Value {
    json!({"screen": "chats", "q": "", "live": true})
}

fn chat_screen(id: &str) -> Value {
    json!({"screen": "chat", "id": id, "live": true})
}

fn form_screen(id: &str, text: &str, model: &str) -> Value {
    json!({"screen": "form", "n": kit::now(), "id": id, "text": text, "model": model})
}

async fn remembered(ctx: &ExtensionContext, name: &str) -> Value {
    sdk::read_store(ctx, LOOK).await.unwrap_or_default()[name].clone()
}

async fn remember(ctx: &ExtensionContext, access: &Access, name: &'static str, value: Value) {
    if access.token_pass_only {
        return;
    }
    // Only a convenience: the question is sent all the same.
    let keep = move |store: &mut Value| {
        if !store.is_object() {
            *store = json!({});
        }
        store[name] = value;
        Ok(())
    };
    let _ = sdk::update_store(ctx, LOOK, keep).await;
}

fn talk_row(view: &mut View, talk: &Talk) -> Value {
    let id = talk.id.as_str();
    let copy = view.act("Copy Conversation", "copy-chat", id);
    let delete = view.danger("Delete Conversation", "delete", id);
    let all = view.danger("Delete All Conversations", "delete-all", Value::Null);
    let actions = [
        view.act("View Conversation", "view", id),
        view.act("Start New Conversation", "new", ""),
        view.keyed(copy, &["cmd"], "c"),
        view.keyed(delete, &["ctrl"], "x"),
        view.keyed(all, &["cmd", "shift"], "backspace"),
    ];
    let count = kit::count(talk.pairs().len(), "message");
    kit::row(id, &kit::line(&talk.title), &kit::local_time(talk.timestamp), "💬", &[&count, &talk.model], &actions)
}

async fn chats_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (mut view, query) = (View::default(), kit::query(state));
    let (all, query) = (talks(ctx).await?, query.trim());
    let mut rows = vec![];
    if query.is_empty() {
        let new = view.act("Start New Conversation", "new", "");
        rows.push(kit::row("new", "New Conversation", "", "➕", &["Ask a new question"], &[new]));
    }
    if let Some((now, asked)) = open(payload) {
        let status = if now.phase == Phase::Working { "Generating…" } else { "Not answered" };
        let actions = [view.act("View Conversation", "view", asked.talk.id.as_str())];
        rows.push(kit::row("open", &kit::line(&asked.question), "", "⏳", &[status, &asked.model], &actions));
    }
    let wanted = query.to_lowercase();
    let found: Vec<&Talk> = all.iter().filter(|talk| talk.title.to_lowercase().contains(&wanted)).take(kit::MAX_ROWS).collect();
    if !query.is_empty() && found.is_empty() {
        let new = view.act("Start New Conversation with Search Text", "new", query);
        rows.push(kit::row("new", "New Conversation", &format!("Ask: “{}”", kit::clip(&kit::line(query), 80)), "➕", &["Press Enter to start"], &[new]));
    }
    rows.extend(found.into_iter().map(|talk| talk_row(&mut view, talk)));
    Ok(kit::finish(state, view, "Conversation History", ui::node("List", json!({"searchBarPlaceholder": "Search conversations"}), rows)))
}

/// A row of a conversation with its three texts to copy.
fn pair_row(view: &mut View, key: &str, texts: (&str, &str), notes: (&str, &str), first: Vec<String>) -> Value {
    let ((question, answer), (subtitle, note)) = (texts, notes);
    let preview = kit::clip(&kit::line(question.lines().next().unwrap_or_default()), 50);
    let mut actions = first;
    let copy = view.act("Copy Question", "copy", question);
    actions.push(view.keyed(copy, &["cmd", "shift"], "q"));
    if !answer.is_empty() {
        let copy = view.act("Copy Answer", "copy", answer);
        actions.push(view.keyed(copy, &["cmd", "shift"], "a"));
        let copy = view.act("Copy Q&A", "copy", format!("Q: {question}\n\nA: {answer}"));
        actions.push(view.keyed(copy, &["cmd", "shift"], "c"));
    }
    kit::row(key, &preview, subtitle, "💬", &[note], &actions)
}

fn pair_markdown(question: &str, answer: &str) -> String {
    format!("**Question**\n\n{}\n\n---\n\n{answer}", kit::plain(question))
}

async fn chat_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let id = ui::text(&kit::top(state), "id").to_owned();
    // Before the file: an answer that is completed in between is then in both, and not in neither.
    let now = open(payload).filter(|(_, asked)| asked.talk.id == id);
    let Some(talk) = talk(ctx, &id).await?.or_else(|| now.as_ref().map(|(_, asked)| asked.talk.clone())) else {
        return Ok(kit::notice(state, View::default(), "This Conversation No Longer Exists", "", &[]));
    };
    let (mut view, pairs) = (View::default(), talk.pairs());
    // Older pairs of a very long conversation are in the copied text.
    let shown = pairs.len().min(kit::MAX_ROWS);
    let room = kit::room(shown + 1) / 2;
    let (mut rows, mut busy) = (vec![], false);
    // An answer that was saved just now is already among the pairs.
    if let Some((now, asked)) = now.filter(|(now, asked)| now.phase != Phase::Working || pairs.last().is_none_or(|(question, answer)| *question != asked.question || *answer != now.text.trim())) {
        let text = now.text.trim();
        let mut body = kit::foreign_markdown(&kit::clip(text, room));
        let (actions, status) = if let Phase::Failed(fault) = &now.phase {
            body += &format!("\n\n**The answer is not saved.** {}", ui::escape_markdown(&fault.text));
            let mut actions = vec![view.act("Try Again", "retry", Value::Null), view.act("Edit Question", "edit", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            if fault.key {
                actions.rotate_right(1);
            }
            (actions, "Not answered")
        } else {
            busy = true;
            if text.is_empty() {
                body = "*Waiting…*".into();
            }
            (vec![view.act("Stop", "stop", Value::Null)], "Generating…")
        };
        let mut row = pair_row(&mut view, "open", (&asked.question, text), (&format!("Q&A {}", pairs.len() + 1), status), actions);
        kit::aside(&mut row, &pair_markdown(&kit::clip(&asked.question, room), &body), vec![]);
        rows.push(row);
    }
    for (at, (question, answer)) in pairs.iter().enumerate().rev().take(shown) {
        let first = if busy { vec![] } else { vec![view.act("Continue This Conversation", "continue", id.as_str())] };
        let mut row = pair_row(&mut view, &at.to_string(), (question, answer), (&format!("Q&A {}", at + 1), ""), first);
        kit::aside(&mut row, &pair_markdown(&kit::clip(question, room), &kit::foreign_markdown(&kit::clip(answer, room))), vec![]);
        rows.push(row);
    }
    let title = kit::clip(&kit::line(&talk.title), 80);
    Ok(kit::finish(state, view, &title, ui::node("List", json!({"isShowingDetail": true, "isLoading": busy}), rows)))
}

/// The model the form starts with.
async fn first_model(ctx: &ExtensionContext, access: &Access, wanted: &str) -> String {
    let fits = |model: &str| !model.is_empty() && (!access.token_pass_only || gateway::has_token_pass(model));
    if fits(wanted) {
        return wanted.to_owned();
    }
    let last = remembered(ctx, "model").await;
    let last = last.as_str().filter(|last| access.models.iter().any(|model| model == last));
    last.or(access.models.first().map(String::as_str)).unwrap_or_default().to_owned()
}

async fn form_view(ctx: &ExtensionContext, state: &mut Value, access: &Access) -> CoreResult {
    let (mut view, screen) = (View::default(), kit::top(state));
    let id = ui::text(&screen, "id");
    let known = if id.is_empty() { None } else { talk(ctx, id).await? };
    let model = first_model(ctx, access, ui::text(&screen, "model")).await;
    let actions = [view.send("Ask Question", "ask", Value::Null), view.send("Choose Another Gateway Model", "choose", Value::Null)];
    let title = if known.is_some() { "Continue asking" } else { "Question" };
    let mut question = kit::field("TextArea", &format!("question-{}", screen["n"]), title, ui::text(&screen, "text"), "Enter your question here");
    question["props"]["autoFocus"] = json!(true);
    let mut options: Vec<(&str, &str)> = access.models.iter().map(|name| (name.as_str(), name.as_str())).collect();
    if !options.iter().any(|(name, _)| *name == model) {
        options.push((&model, &model));
    }
    let picker = if options.len() == 1 { kit::remark("Model", &model) } else { kit::choice(&format!("model-{}", screen["n"]), "Model", &model, &options) };
    let mut fields = vec![question, picker];
    if !access.token_pass_only {
        fields.push(kit::remark("", HINT));
    }
    if let Some(talk) = &known {
        fields.push(kit::remark("Context", &format!("The model gets the {} of this conversation.", kit::count(talk.pairs().len(), "earlier message"))));
    }
    let title = known.map_or("New Conversation".to_owned(), |talk| format!("Continue: {}", kit::clip(&kit::line(&talk.title), 60)));
    Ok(kit::finish(state, view, &title, kit::form(&actions, fields)))
}

async fn models_view(ctx: &ExtensionContext, state: &mut Value, access: &Access) -> CoreResult {
    let (mut view, query) = (View::default(), kit::query(state));
    let models = match gateway::catalog(ctx, access).await {
        Ok(models) => models,
        Err(reason) => {
            let actions = [view.act("Try Again", "again", Value::Null), view.act("Open Settings", "settings", Value::Null)];
            return Ok(kit::notice(state, view, "The Models Could Not Be Loaded", &reason, &actions));
        }
    };
    let mut rows = vec![];
    for model in models.iter().filter(|model| kit::matches(&query, &[ui::text(model, "id"), ui::text(model, "name")])).take(300) {
        let id = ui::text(model, "id");
        let context = model["context"].as_u64().filter(|size| *size > 0).map(|size| format!("{}K context", size / 1000)).unwrap_or_default();
        let pass = if gateway::has_token_pass(id) { "Token Pass" } else { "" };
        let actions = [view.act("Use This Model", "use-model", id), view.act("Refresh Models", "refresh", Value::Null)];
        rows.push(kit::row(id, ui::text(model, "name"), id, "✨", &[pass, &context], &actions));
    }
    if rows.is_empty() {
        let refresh = view.act("Refresh Models", "refresh", Value::Null);
        return Ok(kit::notice(state, view, "No Matching Models", "Try another word.", &[refresh]));
    }
    Ok(kit::finish(state, view, "Models of the AI Gateway", ui::node("List", json!({"searchBarPlaceholder": "Search models"}), rows)))
}

async fn show(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(page) = kit::damaged(ctx, state, &[CHATS]).await {
        return Ok(page);
    }
    match ui::text(&kit::top(state), "screen") {
        "chats" => return chats_view(ctx, payload, state).await,
        "chat" => return chat_view(ctx, payload, state).await,
        "results" => {
            if let Some(page) = compare::results(payload, state) {
                return Ok(page);
            }
            kit::pop(state);
        }
        _ => {}
    }
    let access = match Access::read(payload) {
        Ok(access) => access,
        Err(reason) => return Ok(kit::needs_settings(state, &reason, "You can create a key for the AI Gateway at vercel.com.")),
    };
    match ui::text(&kit::top(state), "screen") {
        "models" => models_view(ctx, state, &access).await,
        "form" => form_view(ctx, state, &access).await,
        _ => Ok(compare::form(state, &access)),
    }
}

// ---- Actions ----

/// The question and the model of the form. With a single model there is no field for it.
async fn typed(ctx: &ExtensionContext, payload: &Value, state: &Value) -> Result<(String, String), String> {
    let screen = kit::top(state);
    let model = kit::entered_line(payload, &format!("model-{}", screen["n"]));
    let model = if model.is_empty() { first_model(ctx, &Access::read(payload)?, ui::text(&screen, "model")).await } else { model };
    Ok((kit::entered(payload, &format!("question-{}", screen["n"])), model))
}

async fn ask(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), String> {
    let (question, model) = typed(ctx, payload, state).await?;
    let id = ui::text(&kit::top(state), "id").to_owned();
    let id = send(ctx, payload, &id, &question, &model).await?;
    remember(ctx, &Access::read(payload)?, "model", json!(model)).await;
    kit::pop(state);
    if kit::top(state)["screen"] != "chat" {
        kit::push(state, chat_screen(&id));
    }
    Ok(())
}

/// Opens the list of all models. What is typed in the form stays.
async fn choose(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> Result<(), String> {
    if kit::top(state)["screen"] == "compare" {
        let (text, models) = compare::typed(payload, state);
        kit::change_top(state, &compare::screen(&text, &models));
    } else {
        let (text, model) = typed(ctx, payload, state).await?;
        let id = ui::text(&kit::top(state), "id").to_owned();
        kit::change_top(state, &form_screen(&id, &text, &model));
    }
    kit::push(state, json!({"screen": "models", "q": ""}));
    Ok(())
}

fn use_model(state: &mut Value, model: &str) {
    kit::pop(state);
    let form = kit::top(state);
    if form["screen"] == "compare" {
        let mut models: Vec<String> = kit::list(&form["models"]).iter().filter_map(|name| name.as_str().map(str::to_owned)).collect();
        if !models.iter().any(|name| name == model) {
            models.push(model.to_owned());
        }
        kit::change_top(state, &compare::screen(ui::text(&form, "text"), &models));
    } else {
        kit::change_top(state, &json!({"n": kit::now(), "model": model}));
    }
}

async fn delete(ctx: &ExtensionContext, payload: &Value, id: Option<String>) -> Result<bool, String> {
    let (title, button) = if id.is_some() { ("Delete this conversation?", "Delete") } else { ("Delete all conversations?", "Delete All") };
    if !kit::confirm(ctx, title, "This cannot be undone.", button).await? {
        return Ok(false);
    }
    // An answer that is still arriving must not bring the conversation back.
    if open(payload).is_some_and(|(_, asked)| id.as_ref().is_none_or(|id| *id == asked.talk.id)) {
        task::forget(payload);
    }
    kit::change_list(ctx, CHATS, move |rows| {
        rows.retain(|row| id.as_ref().is_some_and(|id| row["id"] != id.as_str()));
        Ok(())
    })
    .await?;
    Ok(true)
}

async fn begin(ctx: &ExtensionContext, payload: &Value, state: &mut Value, command: &str) {
    if command == "ask-compare-models" {
        let models: Vec<String> = match Access::read(payload) {
            Ok(access) if !access.token_pass_only => serde_json::from_value(remembered(ctx, "compare").await).unwrap_or_default(),
            _ => vec![],
        };
        kit::change_top(state, &json!({"models": models}));
    }
}

async fn reload(ctx: &ExtensionContext, payload: &Value) -> CoreResult {
    let access = Access::read(payload)?;
    let models = gateway::refresh(ctx, &access).await?;
    if access.token_pass_only && !models.iter().any(|model| gateway::has_token_pass(ui::text(model, "id"))) {
        return Err("The AI Gateway offers none of the Token Pass models. Check your access to models.".into());
    }
    Ok(ui::hud("Refreshed Vercel AI models"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "refresh-models" {
        return if op == "extension:run-command" { reload(ctx, payload).await } else { Ok(sdk::unchanged()) };
    }
    if matches!(op, "extension:dispose-session" | "extension:run-command") {
        // Closing the command ends the answer; what has arrived is kept.
        let kept = stop(ctx, payload).await;
        if op == "extension:dispose-session" {
            task::forget(payload);
            return kept.map(|()| sdk::unchanged());
        }
    }
    let root = if command == "ask-compare-models" { compare::screen("", &[]) } else { chats_screen() };
    let (verb, data) = match kit::step(ctx, op, payload, state, root).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => {
            if op == "extension:run-command" {
                begin(ctx, payload, state, command).await;
            }
            return show(ctx, payload, state).await;
        }
        Step::Verb(verb, data) => (verb, data),
    };
    let text = data.as_str().unwrap_or_default();
    match verb.as_str() {
        "new" => kit::push(state, form_screen("", text, "")),
        "view" => kit::push(state, chat_screen(text)),
        "continue" => {
            let model = talk(ctx, text).await?.ok_or("This conversation no longer exists")?.model;
            kit::push(state, form_screen(text, "", &model));
        }
        "ask" => ask(ctx, payload, state).await?,
        "stop" => stop(ctx, payload).await?,
        "retry" => {
            let (now, asked) = open(payload).ok_or("There is nothing to try again")?;
            let answer = now.text.trim();
            if now.extra["answered"] == true && now.phase != Phase::Working {
                // The answer is there already; only the file was the problem.
                save_once(ctx, asked.talk, asked.question, answer.to_owned()).await?;
                task::forget(payload);
            } else {
                send(ctx, payload, &asked.talk.id, &asked.question, &asked.model).await?;
            }
        }
        "edit" => {
            let (_, asked) = open(payload).ok_or("There is nothing to change")?;
            kit::push(state, form_screen(&asked.talk.id, &asked.question, &asked.model));
        }
        "copy-chat" => {
            let talk = talk(ctx, text).await?.ok_or("This conversation no longer exists")?;
            return ui::copy_text(ctx, &talk.copy(), "Conversation copied").await;
        }
        "delete" | "delete-all" => {
            if !delete(ctx, payload, data.as_str().map(str::to_owned)).await? {
                return Ok(sdk::unchanged());
            }
            let reply = show(ctx, payload, state).await?;
            return Ok(kit::say(reply, if verb == "delete" { "Conversation deleted" } else { "All conversations deleted" }));
        }
        "choose" => choose(ctx, payload, state).await?,
        "use-model" => use_model(state, text),
        "refresh" => {
            gateway::refresh(ctx, &Access::read(payload)?).await?;
        }
        "compare" => {
            let ((question, models), access) = (compare::typed(payload, state), Access::read(payload)?);
            compare::start(ctx, payload, &access, &question, &models)?;
            remember(ctx, &access, "compare", json!(models)).await;
            kit::change_top(state, &compare::screen(&question, &models));
            kit::push(state, json!({"screen": "results", "q": "", "live": true}));
        }
        "new-comparison" => {
            task::forget(payload);
            kit::pop(state);
            kit::change_top(state, &json!({"n": kit::now(), "text": ""}));
        }
        "copy-response" => return ui::copy_text(ctx, &compare::text(payload, data.as_u64())?, "Response copied").await,
        "copy-all" => return ui::copy_text(ctx, &compare::text(payload, None)?, "All responses copied").await,
        _ => {}
    }
    show(ctx, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn talk(id: &str) -> Talk {
        Talk { id: id.into(), title: "Привет".into(), model: "a/b".into(), ..Talk::default() }
    }

    #[test]
    fn two_answers_at_once_are_both_kept() {
        let mut rows = vec![json!("damaged"), json!(talk("old"))];
        put(&mut rows, talk("new"), "1".into(), "one".into());
        // Both windows started from the same state.
        put(&mut rows, talk("new"), "2".into(), "two".into());
        let whole: Talk = serde_json::from_value(rows[0].clone()).unwrap();
        assert_eq!((rows.len(), whole.pairs()), (3, vec![("1", "one"), ("2", "two")]));
        assert_eq!(whole.copy(), "user: 1\n\nassistant: one\n\nuser: 2\n\nassistant: two");
        put(&mut rows, talk("old"), "3".into(), "three".into());
        assert_eq!((&rows[0]["id"], &rows[2]["id"]), (&json!("new"), &json!("old")));
    }

    #[test]
    fn the_file_stays_within_its_limit() {
        let mut rows = vec![json!(talk("a")), json!(talk("b"))];
        put(&mut rows, talk("b"), "q".into(), "x".repeat(MOST_BYTES));
        assert_eq!((rows.len(), &rows[0]["id"]), (1, &json!("b")));
    }

    #[test]
    fn questions_without_an_answer_are_left_out() {
        let message = |role: &str, content: &str| Message { role: role.into(), content: content.into() };
        let talk = Talk { messages: vec![message("user", "a"), message("user", "b"), message("assistant", "c")], ..Talk::default() };
        assert_eq!(talk.pairs(), [("b", "c")]);
    }
}
