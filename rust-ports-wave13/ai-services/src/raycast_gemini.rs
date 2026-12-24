//! Google Gemini. Fourteen of the seventeen commands ask one question and show the streamed
//! answer; each of them is one line in `TASKS`. Chat, history and the model list have their
//! own screens.
mod api;
mod chat;

use crate::kit::{self, Panel};
use api::{Fault, Image, Kind, Phase, Question, Run};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CaptureReply, CaptureTarget, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const MAX_TEXT: usize = 400_000;
/// Google accepts 20 MB for a whole request, and base64 adds a third.
const MAX_IMAGE: u64 = 14 * 1024 * 1024;
const HISTORY_ENTRIES: usize = 100;
const HISTORY_BYTES: usize = 2_000_000;

#[derive(Clone, Copy, PartialEq)]
enum Input {
    /// A question typed by the user, with an optional picture.
    Question,
    /// The text selected in another app.
    Selection,
    Screen,
    ScreenArea,
}

struct Task {
    command: &'static str,
    title: &'static str,
    input: Input,
    /// The answer can replace the selected text, so "Paste" comes first.
    paste: bool,
    prompt: &'static str,
}

const fn task(command: &'static str, title: &'static str, input: Input, paste: bool, prompt: &'static str) -> Task {
    Task { command, title, input, paste, prompt }
}

const SCREENSHOT: &str = "Answer from this screenshot. Without a question, describe what it shows, including important text.";

/// The prompts are also the defaults in `extension.json`; a test compares them.
const TASKS: &[Task] = &[
    task("askAI", "Ask AI", Input::Question, false, "Answer the question directly, then add the details that help."),
    task("askAboutScreen", "Ask About Screen Content", Input::Screen, false, SCREENSHOT),
    task("askAboutSelectedScreen", "Ask About Selected Screen Area", Input::ScreenArea, false, SCREENSHOT),
    task("askAboutSelectedText", "Ask About Selected Text", Input::Selection, true, "Use the given text to answer the question. Without a question, say what matters in it."),
    task("summarize", "Summarize", Input::Selection, false, "Give the main points of this text in a few short sentences."),
    task("explain", "Explain", Input::Selection, false, "Explain this in plain words to someone new to the subject."),
    task("comment", "Add Comments to Code", Input::Selection, true, "Return this code unchanged, with short comments where the purpose is not obvious. Output only the code."),
    task("friendly", "Change Tone to Friendly", Input::Selection, true, "Rewrite this text in a warm, friendly tone and keep its meaning. Output only the new text."),
    task("professional", "Change Tone to Professional", Input::Selection, true, "Rewrite this text in a clear, professional tone, about as long as before, adding no facts. Output only the new text."),
    task("synonym", "Find Synonym", Input::Selection, true, "Reply with one synonym for this word, in the same language and letter case, and nothing else."),
    task("grammar", "Fix Spelling and Grammar", Input::Selection, true, "Correct spelling, grammar and punctuation, and change nothing else. Output only the corrected text."),
    task("longer", "Make Longer", Input::Selection, true, "Expand this text without adding new facts. Output only the new text."),
    task("shorter", "Make Shorter", Input::Selection, true, "Shorten this text and keep its main point. Output only the new text."),
    task("translate", "Translate", Input::Selection, true, "Keep the meaning, tone and formatting. Output only the translation."),
];

/// Pictures and the running answer are too large, or too alive, for the JSON state.
#[derive(Default)]
struct Live {
    images: Mutex<Vec<Image>>,
    question: Mutex<Option<Question>>,
    run: Mutex<Option<Arc<Run>>>,
}

fn sessions() -> MutexGuard<'static, HashMap<String, Arc<Live>>> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Live>>>> = OnceLock::new();
    ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn live(payload: &Value) -> Arc<Live> {
    sessions().entry(ui::text(payload, "sessionId").to_owned()).or_default().clone()
}

fn get<T: Clone>(slot: &Mutex<T>) -> T {
    slot.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn put<T>(slot: &Mutex<T>, value: T) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = value;
}

async fn default_model(ctx: &ExtensionContext) -> String {
    let store = sdk::read_store(ctx, "settings").await.unwrap_or_default();
    api::current_model(ui::text(&store, "model"))
}

/// The instruction for a command: the user's own prompt, or the built-in one.
fn instruction(task: &Task, payload: &Value) -> String {
    let own = kit::preference(payload, "prompt");
    // An emptied system prompt for a free question means "no instruction".
    let prompt = if own.is_empty() && task.input != Input::Question { task.prompt.to_owned() } else { own };
    if task.command != "translate" {
        return prompt;
    }
    let language = |name: &str, default: &str| {
        let value = ui::clean_line(&kit::preference(payload, name), 100);
        if value.is_empty() { default.to_owned() } else { value }
    };
    let wanted = ui::clean_line(&kit::argument(payload, "TranslateLanguage"), 100);
    if wanted.is_empty() {
        let (first, second) = (language("defaultTargetLanguage", "English"), language("secondTargetLanguage", "Chinese"));
        format!("Translate this text into {first}. If it already is in {first}, translate it into {second}. {prompt}")
    } else {
        format!("Translate this text into {wanted}. {prompt}")
    }
}

/// Chat has no built-in instruction to fall back to: an emptied prompt means none.
fn instruction_for_chat(payload: &Value) -> String {
    kit::preference(payload, "prompt")
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if op == "extension:dispose-session" {
        let ended = sessions().remove(ui::text(payload, "sessionId"));
        if let Some(live) = ended {
            chat::keep_partial(ctx, &live).await;
        }
        return Ok(sdk::unchanged());
    }
    match command {
        "history" => history(ctx, op, payload, state).await,
        "setDefaultModel" => models(ctx, op, payload, state).await,
        "aiChat" => chat::handle(ctx, op, payload, state).await,
        _ => {
            let task = TASKS.iter().find(|t| t.command == command).ok_or("Unknown command")?;
            ask(ctx, task, op, payload, state).await
        }
    }
}

fn no_key(state: &mut Value) -> Value {
    kit::key_needed(
        state,
        "Gemini needs an API key",
        "Create a key in Google AI Studio (aistudio.google.com), then add it as \"Gemini API Key\" in the extension settings.",
    )
}

/// Stops an answer and waits until what arrived is saved.
async fn stop(run: &Run) {
    run.stop();
    // Saving takes milliseconds, but a busy disk can need much longer.
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    while run.working() && std::time::Instant::now() < limit {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn ask(ctx: &ExtensionContext, task: &Task, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => return begin(ctx, task, payload, state).await,
        "extension:refresh-session" => return Ok(answer(task, payload, state)),
        "extension:invoke-action" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let live = live(payload);
    let run = get(&live.run);
    let current = |state: &mut Value| if run.is_some() { answer(task, payload, state) } else { form(task, &live, state, None) };
    let Some((verb, data)) = ui::route(state, payload) else {
        return Ok(current(state));
    };
    let text = || run.as_ref().map(|r| r.snapshot().text.trim_end().to_owned()).unwrap_or_default();
    match verb.as_str() {
        "refresh" => begin(ctx, task, payload, state).await,
        "settings" => kit::settings(ctx).await,
        "stop" => {
            if let Some(run) = &run {
                stop(run).await;
            }
            Ok(answer(task, payload, state))
        }
        "again" => match get(&live.question) {
            Some(question) => send(ctx, task, payload, state, question),
            None => begin(ctx, task, payload, state).await,
        },
        "new" => {
            state["draft"] = Value::Null;
            put(&live.run, None);
            Ok(form(task, &live, state, None))
        }
        "submit" | "append" => submitted(ctx, task, &verb, payload, state).await,
        "copy" => kit::copy(ctx, &text(), "Answer copied").await,
        "paste" => {
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": text()})).await?;
            ui::checked(reply, "Tezbar could not paste the answer")?;
            Ok(kit::notice("Answer pasted"))
        }
        "chat" => match get(&live.question) {
            Some(question) => {
                let id = chat::adopt(ctx, &question, &text()).await?;
                launch(ctx, "aiChat", json!({"chatId": id})).await
            }
            None => Ok(current(state)),
        },
        "launch" => launch(ctx, data.as_str().unwrap_or_default(), json!({})).await,
        _ => Ok(current(state)),
    }
}

async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> CoreResult {
    let reply = ctx
        .host("host.window.launchCommand", json!({"commandName": command, "launchContext": context}))
        .await?;
    ui::checked(reply, "Tezbar could not open that command")?;
    Ok(sdk::unchanged())
}

/// The text selected in the app the user came from.
async fn selected(ctx: &ExtensionContext) -> Option<String> {
    let reply = ctx.host("host.selection.read", json!({})).await.ok()?;
    let text = reply.as_str().or_else(|| reply["text"].as_str())?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

async fn begin(ctx: &ExtensionContext, task: &Task, payload: &Value, state: &mut Value) -> CoreResult {
    if kit::preference(payload, "apiKey").is_empty() {
        return Ok(no_key(state));
    }
    let live = live(payload);
    let mut query = kit::argument(payload, "query");
    let mut problem = None;
    match task.input {
        Input::Question => {
            if query.is_empty() {
                query = ui::text(payload, "searchText").trim().to_owned();
            }
        }
        Input::Selection => match selected(ctx).await {
            Some(text) if query.is_empty() => query = text.trim().to_owned(),
            Some(text) => query = format!("{query}\n\n{}", text.trim()),
            None if query.is_empty() => {
                problem = Some("No text is selected. Select text in another app first, or type it here.");
            }
            None => {}
        },
        Input::Screen | Input::ScreenArea => match capture(ctx, task.input).await {
            Ok(Some(images)) => put(&live.images, images),
            Ok(None) => return Ok(sdk::no_view("Screenshot cancelled")),
            Err(reason) => {
                let mut view = View::default();
                let actions = vec![view.act("Try Again", "refresh", Value::Null)];
                return Ok(kit::message(view, state, "Could not take a screenshot", &reason, actions));
            }
        },
    }
    if query.is_empty() {
        return Ok(form(task, &live, state, problem));
    }
    ask_text(ctx, task, payload, state, query).await
}

/// `None` when the user cancelled choosing an area.
async fn capture(ctx: &ExtensionContext, input: Input) -> Result<Option<Vec<Image>>, String> {
    let png = |data: String| Image { mime: "image/png", data };
    if ctx.supports(sdk::CAPTURE_FEATURE) && cfg!(target_os = "windows") {
        let target = if input == Input::Screen { CaptureTarget::Active } else { CaptureTarget::InteractiveRegion };
        return Ok(match ctx.capture_screen(target, 2560).await? {
            CaptureReply::Cancelled { .. } => None,
            CaptureReply::Captured { images } => Some(images.into_iter().map(|i| png(i.data)).collect()),
        });
    }
    if input == Input::ScreenArea {
        return area(ctx).await;
    }
    let reply = ctx.host("host.screen.capture", json!({"maxWidth": 2560})).await?;
    match reply["data"].as_str() {
        Some(data) if !data.is_empty() && reply["mimeType"] == "image/png" => Ok(Some(vec![png(data.to_owned())])),
        _ => Err("Tezbar returned no picture.".into()),
    }
}

#[cfg(target_os = "macos")]
async fn area(ctx: &ExtensionContext) -> Result<Option<Vec<Image>>, String> {
    let folder = tempfile::tempdir_in(&ctx.paths.temp_dir).map_err(|_| "Could not create a temporary folder.")?;
    let path = folder.path().join("area.png");
    let shot = tokio::process::Command::new(tezbar_port_kit::tool::system("/usr/sbin/screencapture"))
        .args(["-i", "-x", "-t", "png"])
        .arg(&path)
        .kill_on_drop(true)
        .status();
    tokio::time::timeout(Duration::from_secs(90), shot)
        .await
        .map_err(|_| "Choosing a screen area took too long.")?
        .map_err(|_| "macOS could not take the screenshot.")?;
    // Escape leaves no file.
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(vec![read_image(path).await?]))
}

#[cfg(not(target_os = "macos"))]
async fn area(_: &ExtensionContext) -> Result<Option<Vec<Image>>, String> {
    Err("This Tezbar version cannot select a screen area. Use \"Ask About Screen Content\" instead.".into())
}

fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes.get(..12)? {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => Some("image/webp"),
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] => match brand {
            b"heic" | b"heix" => Some("image/heic"),
            b"mif1" | b"msf1" => Some("image/heif"),
            _ => None,
        },
        _ => None,
    }
}

async fn read_image(path: PathBuf) -> Result<Image, String> {
    tokio::task::spawn_blocking(move || -> Result<Image, String> {
        let file = std::fs::File::open(&path).map_err(|_| "The picture could not be opened.")?;
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err("Choose a picture file, not a folder.".into());
        }
        let mut bytes = vec![];
        file.take(MAX_IMAGE + 1).read_to_end(&mut bytes).map_err(|_| "The picture could not be read.")?;
        if bytes.len() as u64 > MAX_IMAGE {
            return Err("The picture is larger than 14 MB.".into());
        }
        let mime = image_kind(&bytes).ok_or("Gemini accepts PNG, JPEG, WebP and HEIC pictures.")?;
        Ok(Image { mime, data: STANDARD.encode(bytes) })
    })
    .await
    .map_err(|_| "The picture could not be read.")?
}

fn form(task: &Task, live: &Live, state: &mut Value, problem: Option<&str>) -> Value {
    let mut view = View::default();
    let submit = view.send("Ask Gemini", "submit", Value::Null);
    let append = view.send("Append Selected Text", "append", Value::Null);
    view.shortcut(&append, "v", true);
    let history = view.act("View History", "launch", "history");
    let selection = task.input == Input::Selection;
    let mut prompt = json!({
        "id": "query",
        "title": if selection { "Text" } else { "Question" },
        "placeholder": if selection { "Type or paste the text" } else { "Ask Gemini a question" },
        "value": ui::text(&state["draft"], "text"),
    });
    if state["draft"].is_object() {
        // Tells the app to take this value over what is typed in the field now.
        prompt["replacementId"] = state["draft"]["id"].clone();
        prompt["replacementBase"] = state["draft"]["was"].clone();
    }
    let note = |text: &str| ui::node("Form.Description", json!({"text": text}), vec![]);
    let mut fields: Vec<Value> = problem.map(note).into_iter().collect();
    fields.push(ui::node("Form.TextArea", prompt, vec![]));
    if task.input == Input::Question {
        fields.push(ui::node("Form.FilePicker", json!({"id": "files", "title": "Picture", "allowMultipleSelection": false}), vec![]));
        fields.push(note("The picture is optional and is not carried over to a chat."));
    } else if !selection && !get(&live.images).is_empty() {
        fields.push(note("A screenshot is attached. Leave the question empty for a description."));
    }
    let root = ui::node("Form", json!({"navigationTitle": task.title, "actionIds": [submit, append, history]}), fields);
    kit::show(view, state, task.title, root)
}

/// Fills the text field with a new value although the user may have typed in it.
fn draft(state: &mut Value, was: &str, text: String) {
    let next = state["drafts"].as_u64().unwrap_or(0) + 1;
    state["drafts"] = json!(next);
    state["draft"] = json!({"id": format!("draft-{next}"), "was": was, "text": text});
}

async fn submitted(ctx: &ExtensionContext, task: &Task, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let live = live(payload);
    let typed = kit::field(payload, "query").to_owned();
    if verb == "append" {
        let Some(text) = selected(ctx).await else {
            return Ok(kit::notice("No text is selected in another app"));
        };
        draft(state, &typed, format!("{typed}{text}"));
        return Ok(form(task, &live, state, None));
    }
    let problem = if task.input == Input::Question {
        put(&live.images, vec![]);
        match kit::list(&payload["formValues"]["files"]).first().and_then(Value::as_str) {
            Some(path) => read_image(path.into()).await.map(|image| put(&live.images, vec![image])).err(),
            None => None,
        }
    } else {
        None
    };
    let empty = typed.trim().is_empty() && get(&live.images).is_empty();
    if let Some(problem) = problem.or_else(|| empty.then(|| "Type a question first.".to_owned())) {
        draft(state, &typed, typed.clone());
        return Ok(form(task, &live, state, Some(&problem)));
    }
    ask_text(ctx, task, payload, state, typed.trim().to_owned()).await
}

async fn ask_text(ctx: &ExtensionContext, task: &Task, payload: &Value, state: &mut Value, text: String) -> CoreResult {
    if text.len() > MAX_TEXT {
        let mut view = View::default();
        let actions = vec![view.act("Try Again", "refresh", Value::Null)];
        return Ok(kit::message(view, state, "The text is too long", "Select a shorter part of the text and try again.", actions));
    }
    let question = Question {
        model: default_model(ctx).await,
        system: instruction(task, payload),
        before: vec![],
        text,
        images: get(&live(payload).images),
        threshold: kit::preference(payload, "safetyThreshold"),
    };
    send(ctx, task, payload, state, question)
}

fn send(ctx: &ExtensionContext, task: &Task, payload: &Value, state: &mut Value, question: Question) -> CoreResult {
    let live = live(payload);
    if get(&live.run).is_some_and(|run| run.working()) {
        return Ok(answer(task, payload, state));
    }
    let now = chrono::Utc::now();
    let asked = if question.text.is_empty() { "Picture without a question" } else { &question.text };
    let entry = json!({
        "id": format!("{}", now.timestamp_micros()),
        "timestamp": now.to_rfc3339(),
        "task": task.title,
        "prompt": kit::clip(asked, 20_000),
        "model": question.model,
    });
    state["model"] = json!(question.model);
    put(&live.question, Some(question.clone()));
    let run = api::start(ctx, question, kit::preference(payload, "apiKey"), Default::default(), |ctx, last| async move {
        if last.text.trim().is_empty() {
            return None;
        }
        remember(&ctx, entry, last).await.err().map(|_| "This answer could not be saved to the history.".to_owned())
    })?;
    put(&live.run, Some(run));
    Ok(answer(task, payload, state))
}

fn answer(task: &Task, payload: &Value, state: &mut Value) -> Value {
    let Some(run) = get(&live(payload).run) else {
        return sdk::unchanged();
    };
    let now = run.snapshot();
    let (working, has_text) = (now.phase == Phase::Working, !now.text.trim().is_empty());
    let mut view = View::default();
    let mut actions = vec![];
    if working {
        actions.push(view.act("Stop", "stop", Value::Null));
    } else {
        if let Phase::Failed(fault) = &now.phase {
            actions.push(way_out(&mut view, fault));
        }
        if has_text {
            if task.paste {
                actions.push(view.act("Paste Answer", "paste", Value::Null));
            }
            actions.push(view.act("Copy Answer", "copy", Value::Null));
            actions.push(view.act("Continue in Chat", "chat", Value::Null));
        }
        actions.push(view.act("Ask Again", "again", Value::Null));
        if task.input == Input::Question {
            actions.push(view.act("New Question", "new", Value::Null));
        }
        actions.push(view.act("View History", "launch", "history"));
        actions.push(view.act("Set Default Model", "launch", "setDefaultModel"));
    }
    // The way out of a failure can be one of the usual actions.
    let mut seen = std::collections::HashSet::new();
    actions.retain(|id| seen.insert(id.clone()));
    let markdown = match (&now.phase, has_text) {
        (Phase::Failed(fault), false) => format!("# Gemini did not answer\n\n{}", ui::escape_markdown(&fault.text)),
        (Phase::Stopped, false) => "Stopped before the answer began.".into(),
        (Phase::Working, false) => "Waiting for Gemini…".into(),
        _ => format!("{}{}", api::answer_markdown(&now.text), footnote(&now.phase, now.note.as_deref())),
    };
    let title = format!("{} · {}", task.title, ui::text(state, "model"));
    let root = ui::node(
        "Detail",
        json!({"markdown": markdown, "navigationTitle": title, "isLoading": working, "actionIds": actions}),
        vec![],
    );
    kit::show(view, state, &title, root)
}

/// The first action after a failure is the one that can fix it.
fn way_out(view: &mut View, fault: &Fault) -> String {
    match fault.kind {
        Kind::Key | Kind::Blocked => view.act("Open Settings", "settings", Value::Null),
        Kind::Model => view.act("Set Default Model", "launch", "setDefaultModel"),
        Kind::Cut | Kind::Other => view.act("Try Again", "again", Value::Null),
    }
}

/// Says why an answer that is on screen is not complete.
fn footnote(phase: &Phase, note: Option<&str>) -> String {
    let reason = match phase {
        Phase::Failed(fault) => Some(format!("Incomplete answer. {}", fault.text)),
        Phase::Stopped => Some("You stopped this answer.".to_owned()),
        Phase::Working | Phase::Done => None,
    };
    reason
        .into_iter()
        .chain(note.map(str::to_owned))
        .map(|line| format!("\n\n---\n\n{}", ui::escape_markdown(&line)))
        .collect()
}

/// Adds an entry in front and drops the oldest ones beyond the limits.
fn add_entry(store: &mut Value, entry: Value) {
    let mut used = 0;
    let old = kit::list(&store["entries"]).iter().cloned();
    let kept: Vec<Value> = std::iter::once(entry)
        .chain(old)
        .take(HISTORY_ENTRIES)
        .enumerate()
        .take_while(|(i, e)| {
            used += e.to_string().len();
            *i == 0 || used <= HISTORY_BYTES
        })
        .map(|(_, e)| e)
        .collect();
    store["entries"] = json!(kept);
}

async fn remember(ctx: &ExtensionContext, mut entry: Value, last: api::Snapshot) -> CoreResult {
    entry["response"] = json!(last.text);
    entry["complete"] = json!(last.phase == Phase::Done);
    sdk::update_store(ctx, "history", move |store| {
        add_entry(store, entry);
        Ok(())
    })
    .await
}

fn local_time(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

async fn history(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, id) = match op {
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        "extension:run-command" | "extension:refresh-session" => Default::default(),
        _ => return Ok(sdk::unchanged()),
    };
    if verb == "clear" {
        let body = "All saved questions and answers in this list are deleted. Chats stay.";
        if !kit::confirm(ctx, "Clear the Gemini history?", body, "Clear History").await? {
            return Ok(sdk::unchanged());
        }
        let cleared = sdk::update_store(ctx, "history", |store| {
            *store = json!({});
            Ok(())
        });
        return Ok(match cleared.await {
            Ok(store) => kit::with_notice(history_view(&store, state), "History cleared", true),
            Err(_) => kit::notice("The history could not be cleared"),
        });
    }
    let Ok(store) = sdk::read_store(ctx, "history").await else {
        let mut view = View::default();
        let actions = vec![view.act("Try Again", "refresh", Value::Null)];
        return Ok(kit::message(view, state, "Could not read the history", "The history file is damaged or in use.", actions));
    };
    if !matches!(verb.as_str(), "copy-answer" | "copy-prompt" | "full") {
        return Ok(history_view(&store, state));
    }
    let Some(entry) = kit::list(&store["entries"]).iter().find(|e| e["id"] == id) else {
        return Ok(kit::with_notice(history_view(&store, state), "This entry no longer exists", false));
    };
    match verb.as_str() {
        "copy-answer" => kit::copy(ctx, ui::text(entry, "response"), "Answer copied").await,
        "copy-prompt" => kit::copy(ctx, ui::text(entry, "prompt"), "Prompt copied").await,
        _ => {
            let mut view = View::default();
            let actions = vec![view.act("Copy Answer", "copy-answer", id.clone()), view.act("Copy Prompt", "copy-prompt", id)];
            let back = view.hook("back", Value::Null);
            let markdown = api::answer_markdown(ui::text(entry, "response"));
            let root = ui::node("Detail", json!({"markdown": markdown, "navigationTitle": "Answer", "actionIds": actions, "backActionId": back}), vec![]);
            Ok(kit::show(view, state, "Answer", root))
        }
    }
}

fn history_view(store: &Value, state: &mut Value) -> Value {
    let mut view = View::default();
    let mut rows = vec![];
    for entry in kit::list(&store["entries"]).iter().take(HISTORY_ENTRIES) {
        let (id, prompt, model) = (&entry["id"], ui::text(entry, "prompt"), ui::text(entry, "model"));
        let when = local_time(ui::text(entry, "timestamp"));
        let actions = vec![
            view.act("Copy Answer", "copy-answer", id.clone()),
            view.act("Copy Prompt", "copy-prompt", id.clone()),
            view.act("Show Full Answer", "full", id.clone()),
            view.act("Clear History", "clear", Value::Null),
        ];
        let markdown = format!(
            "**{}**\n\n{}\n\n---\n\n{}\n\n---\n\n{when} · {}{}",
            ui::escape_markdown(ui::text(entry, "task")),
            ui::escape_markdown(&kit::clip(prompt, 2000)),
            api::answer_markdown(&kit::clip(ui::text(entry, "response"), 6000)),
            ui::escape_markdown(model),
            if entry["complete"] == false { " · incomplete" } else { "" },
        );
        let title = ui::clean_line(prompt, 200);
        let mut row = ui::list_item(id.as_str().unwrap_or_default(), &title, "", None, actions);
        row["props"]["keywords"] = json!([ui::text(entry, "task"), model]);
        row["children"] = json!([ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![])]);
        rows.push(row);
    }
    let any = !rows.is_empty();
    if !any {
        rows.push(ui::empty("List.EmptyView", "No answers yet", "Answers of the Gemini commands appear here.", &[]));
    }
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search history", "isShowingDetail": any}), rows);
    kit::show(view, state, "Command History", root)
}

async fn models(ctx: &ExtensionContext, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => Default::default(),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let key = kit::preference(payload, "apiKey");
    if key.is_empty() {
        return Ok(no_key(state));
    }
    if verb == "choose" {
        let name = api::current_model(data.as_str().unwrap_or_default());
        let chosen = name.clone();
        let saved = sdk::update_store(ctx, "settings", move |store| {
            store["model"] = json!(chosen);
            Ok(())
        });
        if saved.await.is_err() {
            return Ok(kit::notice("The default model could not be saved"));
        }
        let reply = model_list(state, "Set Default Model", &name, "Set as Default", None);
        return Ok(kit::with_notice(reply, &format!("Default model: {name}"), true));
    }
    match api::models(&key).await {
        Ok(list) => state["models"] = json!(list),
        Err(fault) => return Ok(models_failed(state, &fault)),
    }
    let default = default_model(ctx).await;
    Ok(model_list(state, "Set Default Model", &default, "Set as Default", None))
}

fn models_failed(state: &mut Value, fault: &Fault) -> Value {
    let mut view = View::default();
    let mut actions = vec![];
    if fault.kind == Kind::Key {
        actions.push(view.act("Open Settings", "settings", Value::Null));
    }
    actions.push(view.act("Try Again", "refresh", Value::Null));
    kit::message(view, state, "Could not load the models", &fault.text, actions)
}

/// The models in `state["models"]`; also used to choose the model of one chat.
fn model_list(state: &mut Value, title: &str, current: &str, action: &str, back: Option<&str>) -> Value {
    let mut view = View::default();
    let list = state["models"].clone();
    let mut rows = vec![];
    for model in kit::list(&list).iter().take(300) {
        let (name, label) = (model[0].as_str().unwrap_or_default(), model[1].as_str().unwrap_or_default());
        let actions = vec![view.act(action, "choose", name), view.act("Refresh", "refresh", Value::Null)];
        let mark = (name == current).then_some("Current");
        rows.push(ui::list_item(name, label, name, mark, actions));
    }
    let refresh = view.act("Refresh", "refresh", Value::Null);
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No models found", "Google offers no text model to this API key.", &[]));
    }
    let mut root = ui::node("List", json!({"searchBarPlaceholder": "Search models", "actionIds": [refresh]}), rows);
    if let Some(verb) = back {
        root["props"]["backActionId"] = json!(view.hook(verb, Value::Null));
    }
    kit::show(view, state, title, root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_definition_and_the_manifest_shows_its_prompt() {
        let manifest: Value = serde_json::from_str(include_str!("../raycast-gemini/extension.json")).unwrap();
        for command in kit::list(&manifest["commands"]) {
            let name = command["name"].as_str().unwrap();
            if ["history", "setDefaultModel", "aiChat"].contains(&name) {
                continue;
            }
            let task = TASKS.iter().find(|t| t.command == name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(command["title"], task.title, "{name}");
            let prompt = kit::list(&command["preferences"]).iter().find(|p| p["name"] == "prompt").unwrap();
            assert_eq!(prompt["default"], task.prompt, "{name}");
        }
    }

    #[test]
    fn translation_directions() {
        let task = TASKS.iter().find(|t| t.command == "translate").unwrap();
        let both = instruction(task, &json!({"preferences": {"defaultTargetLanguage": "Kazakh", "secondTargetLanguage": "Russian"}}));
        assert!(both.contains("into Kazakh") && both.contains("into Russian") && both.ends_with(task.prompt), "{both}");
        let one = instruction(task, &json!({"argumentValues": {"TranslateLanguage": "French"}, "preferences": {"prompt": "Mine"}}));
        assert_eq!(one, "Translate this text into French. Mine");
    }

    #[test]
    fn pictures_are_recognised_by_content() {
        assert_eq!(image_kind(b"\x89PNG\r\n\x1a\n1234"), Some("image/png"));
        assert_eq!(image_kind(b"\xff\xd8\xff123456789"), Some("image/jpeg"));
        assert_eq!(image_kind(b"RIFF1234WEBPVP8"), Some("image/webp"));
        assert_eq!(image_kind(b"\0\0\0\x18ftypheic"), Some("image/heic"));
        assert_eq!(image_kind(b"%PDF-1.7 long enough"), None);
        assert_eq!(image_kind(b""), None);
    }

    #[test]
    fn history_is_bounded_by_count_and_size() {
        let mut store = json!({});
        for i in 0..HISTORY_ENTRIES + 5 {
            add_entry(&mut store, json!({"id": i, "response": "x"}));
        }
        assert_eq!(kit::list(&store["entries"]).len(), HISTORY_ENTRIES);
        assert_eq!(store["entries"][0]["id"], HISTORY_ENTRIES + 4);
        for i in 0..10 {
            add_entry(&mut store, json!({"id": i, "response": "я".repeat(200_000)}));
        }
        assert!(store.to_string().len() < HISTORY_BYTES + 1000);
        assert_eq!(store["entries"][0]["id"], 9);
    }
}
