//! Huggingcast: summaries and chats with models that Hugging Face runs.
//!
//! Questions, conversations and custom models are kept on this computer. The token only goes to
//! Hugging Face.
use crate::kit::{self, array, copy, danger, text, After, App, Fault, View};
use crate::{stream, tools};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, path::{Path, PathBuf}, sync::{Arc, LazyLock, Mutex}, time::{Duration, Instant}};
use tezbar_extension_sdk::{self as sdk, encode_component as enc, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Notify;

const ROUTER: &str = "https://router.huggingface.co";
const DEFAULT: &str = "meta-llama/Llama-3.1-8B-Instruct";
/// What the form offers when the list of Hugging Face cannot be read.
const KNOWN: [&str; 3] = [DEFAULT, "meta-llama/Llama-3.3-70B-Instruct", "Qwen/Qwen2.5-72B-Instruct"];
const ASSISTANT: &str = "You are a helpful assistant.";
const MISSING: &str = "Add a Hugging Face access token in the extension settings. Hugging Face creates them at huggingface.co/settings/tokens; it needs the permission to call Inference Providers.";
const STORE: &str = "data";
const FILE: &str = "hugging-face-ai-data.json";
/// The key that marks a file of this extension, and of the Raycast one.
const MARK: &str = "raycast-hugging-face";
const KEYS: [&str; 3] = ["questions", "conversations", "models"];
const MOST_FILE: u64 = 32 * 1024 * 1024;
const MOST_ANSWER: usize = 200_000;
const REDRAW: Duration = Duration::from_millis(250);

/// The answers that arrive right now, by the id of their question.
static RUNS: LazyLock<Mutex<HashMap<String, Arc<Run>>>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Run {
    text: Mutex<String>,
    stop: Notify,
}

struct Hugging {
    token: Result<String, Fault>,
    models: Vec<String>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The name of a model, such as `meta-llama/Llama-3.1-8B-Instruct`.
fn model_name(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let part = |part: &str| !part.is_empty() && !part.starts_with('.') && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    (raw.len() <= 200 && raw.split('/').count() <= 2 && raw.split('/').all(part)).then_some(raw)
}

/// What Hugging Face says is wrong, without the token.
fn explain(status: u16, body: &[u8], token: &str) -> Fault {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    let error = &body["error"];
    let said = error.as_str().or(error["message"].as_str()).or(body["message"].as_str()).unwrap_or_default();
    let said = ui::bounded(&ui::clean_line(said, 2000).replace(token, "***"), 300);
    match status {
        401 => Fault::setup("Hugging Face does not accept this token. Check it in the extension settings."),
        402 => "Your Hugging Face account has no credits left for this month.".into(),
        403 => Fault::setup(format!("This token may not do that. It needs the permission to call Inference Providers. {said}").trim_end()),
        404 => "Hugging Face does not run this model any more. Choose another one.".into(),
        429 => "Hugging Face is rate limiting requests. Try again in a moment.".into(),
        500..=599 => format!("Hugging Face is having problems (HTTP {status}). {said}").trim_end().into(),
        _ if said.is_empty() => format!("Hugging Face refused this (HTTP {status}).").into(),
        _ => format!("Hugging Face says: {said}").into(),
    }
}

/// What one line of a streamed answer adds. `None` is the end.
fn piece(line: &str, token: &str) -> Result<Option<String>, Fault> {
    let Some(data) = line.strip_prefix("data:").map(str::trim) else { return Ok(Some(String::new())) };
    if data == "[DONE]" {
        return Ok(None);
    }
    let event: Value = serde_json::from_str(data).map_err(|_| "Hugging Face sent an answer Tezbar could not read")?;
    if !event["error"].is_null() {
        return Err(explain(400, data.as_bytes(), token));
    }
    Ok(Some(text(&event["choices"][0]["delta"], "content").to_owned()))
}

/// The messages for a question: the rules of the model, what was said before and the question.
fn messages(questions: &[Value], id: &str, prompt: &str) -> Vec<Value> {
    let Some(asked) = questions.iter().find(|question| question["id"] == id) else { return vec![] };
    let mut all = vec![json!({"role": "system", "content": prompt})];
    // The store has the newest question first.
    let same = questions.iter().rev().filter(|question| question["conversationId"] == asked["conversationId"]);
    for question in same.take_while(|question| question["id"] != id).filter(|question| !text(question, "response").trim().is_empty()) {
        all.push(json!({"role": "user", "content": question["prompt"]}));
        all.push(json!({"role": "assistant", "content": question["response"]}));
    }
    all.push(json!({"role": "user", "content": asked["prompt"]}));
    all
}

/// Remote pictures in an answer become text, so that an answer cannot make Tezbar load an address.
fn answer_markdown(text: &str) -> String {
    text.replace("![", "!\\[").replace("<img", "&lt;img").replace("<IMG", "&lt;IMG")
}

async fn all(ctx: &ExtensionContext) -> Result<Value, Fault> {
    let mut store = sdk::read_store(ctx, STORE).await?;
    if !store.is_object() {
        store = json!({});
    }
    Ok(store)
}

/// Changes one of the lists on disk.
async fn change(ctx: &ExtensionContext, change: impl FnOnce(&mut Value) + Send + 'static) -> Result<(), String> {
    sdk::update_store(ctx, STORE, move |store| {
        if !store.is_object() {
            *store = json!({});
        }
        for key in KEYS {
            if !store[key].is_array() {
                store[key] = json!([]);
            }
        }
        change(store);
        Ok(())
    })
    .await?;
    Ok(())
}

fn each<'a>(store: &'a mut Value, list: &str) -> impl Iterator<Item = &'a mut Value> {
    store.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten().filter(|row| row.is_object())
}

fn without(store: &mut Value, list: &str, gone: impl Fn(&Value) -> bool) {
    if let Some(rows) = store.get_mut(list).and_then(Value::as_array_mut) {
        rows.retain(|row| !gone(row));
    }
}

/// Reads a streamed answer into `run`.
async fn answer(ctx: &ExtensionContext, run: &Run, token: &str, body: &Value) -> Result<(), Fault> {
    let response = stream::open(Method::POST, &format!("{ROUTER}/v1/chat/completions"), token, Some(body), false).await?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(explain(status, &stream::beginning(response).await, token));
    }
    let mut lines = stream::Lines::new(response);
    let mut drawn = Instant::now();
    loop {
        let line = tokio::time::timeout(Duration::from_secs(90), lines.next()).await;
        let line = line.map_err(|_| "Hugging Face stopped answering")??;
        let Some(line) = line else { return Err("The connection ended before the answer was complete".into()) };
        let Some(new) = piece(&line, token)? else { break };
        let long = {
            let mut text = locked(&run.text);
            text.push_str(&new);
            text.len() > MOST_ANSWER
        };
        if long {
            return Err("The answer is longer than Tezbar shows".into());
        }
        if !new.is_empty() && drawn.elapsed() > REDRAW {
            drawn = Instant::now();
            let _ = ctx.invalidate();
        }
    }
    if locked(&run.text).trim().is_empty() { Err("Hugging Face sent an empty answer. Try again.".into()) } else { Ok(()) }
}

/// Runs a question to its end and saves what came of it.
async fn finish(ctx: ExtensionContext, id: String, run: Arc<Run>, token: String, body: Value) {
    let outcome = tokio::select! {
        biased;
        () = run.stop.notified() => Err(Fault::from("You stopped this answer.")),
        outcome = answer(&ctx, &run, &token, &body) => outcome,
    };
    let (response, note) = (locked(&run.text).clone(), outcome.err().map(|fault| fault.message));
    let asked = id.clone();
    let _ = change(&ctx, move |store| {
        if let Some(question) = each(store, "questions").find(|question| question["id"] == asked) {
            question["response"] = json!(response);
            question["isStreaming"] = json!(false);
            if let Some(note) = note {
                question["note"] = json!(note);
            }
        }
    })
    .await;
    locked(&RUNS).remove(&id);
    let _ = ctx.invalidate();
    // A redraw that met a running action was skipped; ask once more.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = ctx.invalidate();
}

/// The data of a file that this extension or the Raycast one wrote.
fn imported(bytes: &[u8]) -> Result<Value, String> {
    let data: Value = serde_json::from_slice(bytes).map_err(|_| "This is not a JSON file")?;
    if data[MARK] != true || data["version"] != "1.0" {
        return Err("This file was not exported by Huggingcast, or by a newer version".into());
    }
    let mut store = json!({});
    for key in KEYS {
        let rows = match &data[key] {
            Value::Null => &[],
            Value::Array(rows) => rows.as_slice(),
            _ => return Err(format!("The {key} in this file cannot be read")),
        };
        // Everything is found by its id later.
        store[key] = rows.iter().filter(|row| !text(row, "id").is_empty()).cloned().collect();
    }
    Ok(store)
}

fn chosen(payload: &Value, field: &str) -> Option<PathBuf> {
    payload["formValues"][field][0].as_str().filter(|path| !path.is_empty()).map(tools::expanded).filter(|path| path.is_absolute())
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let about = path.metadata().map_err(|_| "This file cannot be opened")?;
    if !about.is_file() || about.len() > MOST_FILE {
        return Err("Choose a JSON file that Huggingcast exported".into());
    }
    std::fs::read(path).map_err(|_| "This file cannot be read".into())
}

fn write_file(folder: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let save = || -> std::io::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(bytes)?;
        temp.persist(folder.join(FILE))?;
        Ok(())
    };
    save().map_err(|_| "The file could not be written to this folder".into())
}

/// The first line of a question as the name of its conversation.
fn headline(prompt: &str) -> String {
    let line = ui::clean_line(prompt.trim().lines().next().unwrap_or_default(), 1000);
    let short: String = line.chars().take(60).collect();
    if short.len() < line.len() { format!("{}…", short.trim_end()) } else { short }
}

impl Hugging {
    fn token(&self) -> Result<&str, Fault> {
        self.token.as_deref().map_err(Clone::clone)
    }

    async fn ask(&self, ctx: &ExtensionContext, screen: &mut Value, prompt: &str) -> Result<After, Fault> {
        let token = self.token()?.to_owned();
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Err("Type a question first".into());
        }
        if screen["working"].is_string() {
            return Err("Wait for the answer, or stop it first".into());
        }
        let store = all(ctx).await?;
        let conversation = text(screen, "conversation").to_owned();
        let model = array(&store["models"]).iter().find(|model| model["id"] == screen["model"]).cloned();
        let mut question = json!({"id": kit::new_id()?, "conversationId": conversation, "prompt": prompt, "response": "", "createdAt": now(), "isStreaming": true});
        if let Some(model) = &model {
            question["modelId"] = model["id"].clone();
        }
        let id = text(&question, "id").to_owned();
        let mut questions = vec![question.clone()];
        questions.extend(array(&store["questions"]).iter().cloned());
        let model = model.unwrap_or_default();
        let name = model_name(text(&model, "model")).unwrap_or(DEFAULT);
        let rules = Some(text(&model, "prompt")).filter(|rules| !rules.trim().is_empty()).unwrap_or(ASSISTANT);
        let body = json!({"model": name, "messages": messages(&questions, &id, rules), "max_tokens": 500, "stream": true});
        let title = headline(prompt);
        change(ctx, move |store| {
            if !array(&store["conversations"]).iter().any(|known| known["id"] == conversation) {
                let new = json!({"id": conversation, "title": title, "createdAt": now()});
                if let Some(all) = store["conversations"].as_array_mut() {
                    all.push(new);
                }
            }
            if let Some(all) = store["questions"].as_array_mut() {
                all.insert(0, question);
            }
        })
        .await?;
        let run = Arc::new(Run::default());
        locked(&RUNS).insert(id.clone(), run.clone());
        ctx.spawn(finish(ctx.clone(), id, run, token, body))?;
        screen["query"] = json!("");
        Ok(After::Reload)
    }

    async fn load_chat(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        self.token()?;
        if text(screen, "conversation").is_empty() {
            screen["conversation"] = json!(kit::new_id()?);
        }
        let store = all(ctx).await?;
        let mut rows: Vec<Value> = array(&store["questions"]).iter().filter(|question| question["conversationId"] == screen["conversation"]).cloned().collect();
        screen["working"] = Value::Null;
        for row in &mut rows {
            let run = locked(&RUNS).get(text(row, "id")).cloned();
            match run {
                Some(run) => {
                    row["response"] = json!(locked(&run.text).clone());
                    screen["working"] = row["id"].clone();
                }
                None if row["isStreaming"] == true => {
                    row["isStreaming"] = json!(false);
                    row["note"] = json!("This answer was interrupted.");
                }
                None => {}
            }
        }
        rows.truncate(100);
        // While an answer arrives the background task asks for new drawings.
        screen["polls"] = json!(screen["working"].is_string());
        screen["rows"] = json!(rows);
        screen["models"] = store["models"].clone();
        Ok(())
    }

    fn draw_chat(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let models = array(&screen["models"]);
        let named = |id: &Value| models.iter().find(|model| model["id"] == *id).map(|model| text(model, "name"));
        let working = screen["working"].is_string();
        let prompt = text(screen, "query").trim();
        let mut common = vec![];
        if working {
            common.push(view.action("Stop Answer", "stop", screen["working"].clone()));
        } else {
            if !prompt.is_empty() {
                common.push(view.action("Ask Question", "ask", Value::Null));
            }
            common.push(view.action("Write a Longer Question", "push", json!({"kind": "question", "conversation": screen["conversation"], "model": screen["model"], "text": prompt})));
        }
        common.push(view.action("New Conversation", "push", json!({"kind": "chat", "server": true, "model": screen["model"]})));
        let choices = std::iter::once(("default", "Default Model")).chain(models.iter().map(|model| (text(model, "id"), text(model, "name"))));
        let current = if named(&screen["model"]).is_some() { text(screen, "model") } else { "default" };
        let dropdown = view.dropdown("Model", current, "model", choices);
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let response = text(row, "response");
            let busy = row["id"] == screen["working"];
            let mut actions = common.clone();
            if !response.is_empty() {
                actions.push(copy(view, "Copy Answer", response, "Answer copied"));
            }
            actions.push(copy(view, "Copy Question", text(row, "prompt"), "Question copied"));
            if !busy {
                actions.push(danger(view, "Delete Question…", "forget", row["id"].clone()));
            }
            let mut notes = vec![];
            if busy {
                notes.push(kit::tag("Answering", "blue"));
            } else if row["note"].is_string() {
                notes.push(kit::tag("Incomplete", "orange"));
            }
            let mut item = kit::row(text(row, "id"), text(row, "prompt"), "", notes, actions);
            let mut body = answer_markdown(response);
            if busy && response.is_empty() {
                body = "*Waiting for the answer…*".into();
            }
            if let Some(note) = row["note"].as_str() {
                body += &format!("\n\n> {}", ui::escape_markdown(note));
            }
            let model = named(&row["modelId"]).unwrap_or("Default").to_owned();
            let words = response.split_whitespace().count().to_string();
            kit::aside(&mut item, &body, &[("Question", text(row, "prompt").to_owned()), ("Date", kit::stamp(text(row, "createdAt"))), ("Model", model), ("Words", words)]);
            rows.push(item);
        }
        let mut props = kit::searched("Ask a question", false);
        props["searchBarAccessory"] = dropdown;
        props["isShowingDetail"] = json!(!rows.is_empty());
        if rows.is_empty() {
            let hint = if prompt.is_empty() { "Type a question in the search field." } else { "Press Enter to ask." };
            rows.push(ui::empty("List.EmptyView", "Ask a Question", hint, &common));
        }
        ("Ask Question".into(), kit::list(rows, props))
    }

    fn draw_conversations(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let new = view.action("New Conversation", "push", json!({"kind": "chat", "server": true, "model": "default"}));
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let (id, title) = (text(row, "id"), text(row, "title"));
            let actions = vec![
                view.action("Open Conversation", "push", json!({"kind": "chat", "server": true, "model": "default", "conversation": id})),
                new.clone(),
                view.action("Rename Conversation", "push", json!({"kind": "rename", "id": id, "title": title})),
                danger(view, "Delete Conversation…", "drop-conversation", json!({"id": id, "title": title})),
            ];
            let asked = array(&row["asked"]);
            let mut item = kit::row(id, title, "", vec![kit::note(kit::plural(asked.len(), "question"))], actions);
            let list: String = asked.iter().take(30).filter_map(Value::as_str).map(|line| format!("- {}\n", ui::escape_markdown(&ui::clean_line(line, 300)))).collect();
            let body = if list.is_empty() { "No questions yet.".into() } else { format!("### Questions\n\n{list}") };
            kit::aside(&mut item, &body, &[("Title", title.to_owned()), ("Created", kit::stamp(text(row, "createdAt")))]);
            rows.push(item);
        }
        let detail = !rows.is_empty();
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Conversations Yet", "Your conversations are kept here.", &[new]));
        }
        ("Conversations".into(), kit::list(rows, json!({"isShowingDetail": detail, "searchBarPlaceholder": "Search conversations"})))
    }

    fn draw_models(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let new = view.action("New Model", "push", json!({"kind": "model"}));
        let mut rows = vec![];
        for row in array(&screen["rows"]) {
            let (id, name, model) = (text(row, "id"), text(row, "name"), text(row, "model"));
            let mut actions = vec![new.clone(), view.action("Edit Model", "push", json!({"kind": "model", "old": row}))];
            if model_name(model).is_some() {
                actions.push(view.action("Open on Hugging Face", "open", format!("https://huggingface.co/{model}")));
            }
            actions.push(danger(view, "Delete Model…", "drop-model", json!({"id": id, "name": name})));
            let mut item = kit::row(id, name, "", vec![], actions);
            kit::aside(&mut item, &ui::escape_markdown(text(row, "prompt")), &[("Name", name.to_owned()), ("Model", model.to_owned()), ("Created", kit::stamp(text(row, "createdAt")))]);
            rows.push(item);
        }
        let detail = !rows.is_empty();
        if rows.is_empty() {
            rows.push(ui::empty("List.EmptyView", "No Models Yet", "A model has its own instructions, for example for translating or for reviewing code.", &[new]));
        }
        ("Models".into(), kit::list(rows, json!({"isShowingDetail": detail, "searchBarPlaceholder": "Search models"})))
    }

    fn draw_form(&self, screen: &Value, view: &mut View) -> (String, Value) {
        let (title, fields, submit) = match text(screen, "kind") {
            "question" => {
                let field = kit::field("TextArea", "question", "Question", json!({"defaultValue": screen["text"], "required": true}));
                ("Ask Question", vec![field], view.submit("Ask", "ask-long", Value::Null))
            }
            "rename" => {
                let field = kit::field("TextField", "title", "Title", json!({"defaultValue": screen["title"], "required": true}));
                ("Rename Conversation", vec![field], view.submit("Rename", "rename", screen["id"].clone()))
            }
            "model" => {
                let old = &screen["old"];
                let or = |name: &str, other: &str| Some(text(old, name)).filter(|value| !value.is_empty()).unwrap_or(other).to_owned();
                let options: Vec<Value> = array(&screen["offered"]).iter().map(|name| json!([name, name])).collect();
                let fields = vec![
                    kit::field("TextField", "name", "Name", json!({"defaultValue": or("name", ""), "placeholder": "Optional"})),
                    kit::field("TextArea", "prompt", "Instructions", json!({"defaultValue": or("prompt", ASSISTANT), "required": true})),
                    kit::field("Dropdown", "model", "Model", json!({"options": options, "defaultValue": or("model", DEFAULT)})),
                ];
                let title = if old.is_object() { "Edit Model" } else { "New Model" };
                (title, fields, view.submit("Save Model", "save-model", old["id"].clone()))
            }
            "import" => {
                let field = kit::field("FilePicker", "files", "File", json!({"allowMultipleSelection": false, "canChooseFiles": true, "canChooseDirectories": false, "required": true}));
                let note = kit::describe("", "The file replaces all questions, conversations and models of this extension. A file from the Raycast extension works too.");
                ("Import Data", vec![field, note], view.submit("Import", "import", Value::Null))
            }
            "export" => {
                let field = kit::field("FilePicker", "folders", "Folder", json!({"allowMultipleSelection": false, "canChooseFiles": false, "canChooseDirectories": true, "required": true}));
                let note = kit::describe("", &format!("All questions, conversations and models are written to {FILE} in this folder. The token is not in it."));
                ("Export Data", vec![field, note], view.submit("Export", "export", Value::Null))
            }
            _ => {
                let options: Vec<Value> = self.models.iter().map(|name| json!([name, name])).collect();
                let first = Some(text(screen, "model")).filter(|model| !model.is_empty()).or(self.models.first().map(String::as_str));
                let fields = vec![
                    kit::field("TextArea", "text", "Text", json!({"defaultValue": screen["text"], "required": true})),
                    kit::field("Dropdown", "model", "Model", json!({"options": options, "defaultValue": first})),
                ];
                ("Summarize", fields, view.submit("Summarize", "summarize", Value::Null))
            }
        };
        let mut actions = vec![submit];
        if screen["kind"] == "summarize" {
            actions.push(view.action("Use Selected Text", "selection", Value::Null));
        }
        (title.into(), kit::form(title, fields, actions))
    }

    async fn summarize(&self, input: &str, model: &str) -> Result<String, Fault> {
        let (token, input) = (self.token()?, input.trim());
        if input.is_empty() {
            return Err("Enter a text to summarize".into());
        }
        let model = model_name(model).ok_or_else(|| Fault::setup("Enter the names of summarization models in the extension settings"))?;
        let url = format!("{ROUTER}/hf-inference/models/{}", model.split('/').map(enc).collect::<Vec<_>>().join("/"));
        let reply = web::Request::post(url, json!({"inputs": input})).bearer(token).timeout(90).send().await?;
        if !reply.ok() {
            return Err(explain(reply.status, &reply.body, token));
        }
        let body = reply.json()?;
        let found = body[0]["summary_text"].as_str().or(body["summary_text"].as_str()).unwrap_or_default().trim().to_owned();
        if found.is_empty() { Err("Hugging Face sent no summary for this text".into()) } else { Ok(found) }
    }
}

/// The chat models that Hugging Face runs now.
async fn offered() -> Option<Vec<Value>> {
    let body = web::Request::get(format!("{ROUTER}/v1/models")).timeout(10).json().await.ok()?;
    let mut names: Vec<&str> = array(&body["data"]).iter().filter_map(|model| model_name(text(model, "id"))).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    (!names.is_empty()).then(|| names.into_iter().take(300).map(|name| json!(name)).collect())
}

impl App for Hugging {
    fn home(&self, command: &str) -> Value {
        match command {
            "ask-question" => json!({"kind": "chat", "server": true, "model": "default"}),
            "conversations" => json!({"kind": "conversations"}),
            "models" => json!({"kind": "models"}),
            "import-data" => json!({"kind": "import"}),
            "export-data" => json!({"kind": "export"}),
            _ => json!({"kind": "summarize", "text": ""}),
        }
    }

    async fn load(&self, ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
        match text(screen, "kind") {
            "chat" => self.load_chat(ctx, screen).await,
            "conversations" => {
                let store = all(ctx).await?;
                let mut rows = array(&store["conversations"]).to_vec();
                rows.retain(Value::is_object);
                rows.sort_by(|a, b| text(b, "createdAt").cmp(text(a, "createdAt")));
                rows.truncate(200);
                for row in &mut rows {
                    let asked = array(&store["questions"]).iter().filter(|question| question["conversationId"] == row["id"]);
                    row["asked"] = asked.map(|question| question["prompt"].clone()).collect();
                }
                screen["rows"] = json!(rows);
                Ok(())
            }
            "models" => {
                screen["rows"] = all(ctx).await?["models"].take();
                Ok(())
            }
            "model" => {
                let mut names = offered().await.unwrap_or_else(|| KNOWN.iter().map(|name| json!(name)).collect());
                let current = screen["old"]["model"].as_str().unwrap_or(DEFAULT);
                // The form must be able to show what is saved, also when it is not offered now.
                if !names.iter().any(|name| name == current) {
                    names.insert(0, json!(current));
                }
                screen["offered"] = json!(names);
                Ok(())
            }
            "summarize" => self.token().map(|_| ()),
            _ => Ok(()),
        }
    }

    fn draw(&self, screen: &Value, view: &mut View) -> (String, Value) {
        match text(screen, "kind") {
            "chat" => self.draw_chat(screen, view),
            "conversations" => self.draw_conversations(screen, view),
            "models" => self.draw_models(screen, view),
            "summary" => {
                let summary = text(screen, "text");
                let actions = vec![view.action("Paste Summary", "paste", summary), copy(view, "Copy Summary", summary, "Summary copied")];
                ("Summary".into(), kit::page(&ui::escape_markdown(summary), actions))
            }
            _ => self.draw_form(screen, view),
        }
    }

    async fn act(&self, ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, screen: &mut Value) -> Result<After, Fault> {
        let id = data.as_str().or(data["id"].as_str()).unwrap_or_default().to_owned();
        match verb {
            "ask" => {
                let prompt = text(screen, "query").to_owned();
                self.ask(ctx, screen, &prompt).await
            }
            "ask-long" => {
                let mut chat = json!({"kind": "chat", "server": true, "model": screen["model"], "conversation": screen["conversation"]});
                self.ask(ctx, &mut chat, text(&payload["formValues"], "question")).await?;
                Ok(After::Swap(chat, String::new()))
            }
            "stop" => {
                if let Some(run) = locked(&RUNS).get(&id) {
                    run.stop.notify_one();
                }
                // The end of the background task draws the result.
                Ok(After::Reply(sdk::unchanged()))
            }
            "model" => {
                screen["model"] = json!(text(&payload["formValues"], "value"));
                Ok(After::Redraw)
            }
            "forget" => {
                if !kit::confirm(ctx, "Delete this question?", "The question and its answer cannot be brought back.", "Delete").await? {
                    return Ok(After::Redraw);
                }
                change(ctx, move |store| without(store, "questions", |row| row["id"] == id)).await?;
                Ok(After::Changed("Question deleted".into()))
            }
            "rename" => {
                let title = ui::clean_line(kit::typed(payload, "title"), 300);
                if title.is_empty() {
                    return Err("Enter a title".into());
                }
                change(ctx, move |store| {
                    if let Some(row) = each(store, "conversations").find(|row| row["id"] == id) {
                        row["title"] = json!(title);
                    }
                })
                .await?;
                Ok(After::Done("Conversation renamed".into()))
            }
            "drop-conversation" => {
                let question = format!("\"{}\" and its questions cannot be brought back.", text(&data, "title"));
                if !kit::confirm(ctx, "Delete this conversation?", &question, "Delete").await? {
                    return Ok(After::Redraw);
                }
                change(ctx, move |store| {
                    without(store, "conversations", |row| row["id"] == id);
                    without(store, "questions", |row| row["conversationId"] == id);
                })
                .await?;
                Ok(After::Changed("Conversation deleted".into()))
            }
            "save-model" => {
                let model = model_name(kit::typed(payload, "model")).ok_or("Choose a model")?.to_owned();
                let prompt = kit::typed(payload, "prompt").to_owned();
                if prompt.is_empty() {
                    return Err("Enter the instructions of the model".into());
                }
                let name = Some(ui::clean_line(kit::typed(payload, "name"), 200)).filter(|name| !name.is_empty()).unwrap_or("Untitled Model".into());
                let new = kit::new_id()?;
                change(ctx, move |store| {
                    let saved = json!({"name": name, "prompt": prompt, "model": model});
                    let old = each(store, "models").find(|row| !id.is_empty() && row["id"] == id);
                    if let Some(old) = old {
                        for key in ["name", "prompt", "model"] {
                            old[key] = saved[key].clone();
                        }
                    } else if let Some(all) = store["models"].as_array_mut() {
                        let mut saved = saved;
                        (saved["id"], saved["createdAt"]) = (json!(new), json!(now()));
                        all.push(saved);
                    }
                })
                .await?;
                Ok(After::Done("Model saved".into()))
            }
            "drop-model" => {
                let question = format!("\"{}\" cannot be brought back. Its questions stay.", text(&data, "name"));
                if !kit::confirm(ctx, "Delete this model?", &question, "Delete").await? {
                    return Ok(After::Redraw);
                }
                change(ctx, move |store| {
                    without(store, "models", |row| row["id"] == id);
                    for question in each(store, "questions").filter(|question| question["modelId"] == id) {
                        question["modelId"] = Value::Null;
                    }
                })
                .await?;
                Ok(After::Changed("Model deleted".into()))
            }
            "selection" => {
                screen["model"] = json!(kit::typed(payload, "model"));
                match kit::selected_behind(ctx).await {
                    Some(found) => screen["text"] = json!(ui::bounded(&found, 200_000)),
                    None => return Err("No text is selected in the other program".into()),
                }
                Ok(After::Redraw)
            }
            "summarize" => {
                let values = &payload["formValues"];
                let summary = self.summarize(text(values, "text"), text(values, "model")).await?;
                (screen["text"], screen["model"]) = (values["text"].clone(), values["model"].clone());
                Ok(After::Push(json!({"kind": "summary", "text": summary})))
            }
            "paste" => {
                let reply = ctx.host("host.clipboard.pasteText", json!({"text": id})).await?;
                ui::checked(reply, "Tezbar could not paste the summary")?;
                Ok(After::Reply(ui::hud("Summary pasted")))
            }
            "import" => {
                let path = chosen(payload, "files").ok_or("Choose a file first")?;
                let read = tokio::task::spawn_blocking(move || imported(&read_file(&path)?)).await;
                let new = read.map_err(|_| "Reading the file was interrupted")??;
                let count = |key: &str, noun: &str| kit::plural(array(&new[key]).len(), noun);
                let what = format!("{}, {} and {}", count("questions", "question"), count("conversations", "conversation"), count("models", "model"));
                let question = format!("The file has {what}. They replace everything this extension has now. This cannot be undone.");
                if !kit::confirm(ctx, "Replace all data?", &question, "Replace").await? {
                    // The form keeps what was chosen.
                    return Ok(After::Reply(sdk::unchanged()));
                }
                change(ctx, move |store| *store = new).await?;
                Ok(After::Said(format!("Imported {what}")))
            }
            "export" => {
                let folder = chosen(payload, "folders").filter(|folder| folder.is_dir()).ok_or("Choose a folder first")?;
                let file = folder.join(FILE);
                if file.exists() && !kit::confirm(ctx, "Replace the file?", &format!("{FILE} is already in this folder."), "Replace").await? {
                    return Ok(After::Reply(sdk::unchanged()));
                }
                let store = all(ctx).await?;
                let mut data = json!({MARK: true, "version": "1.0"});
                for key in KEYS {
                    data[key] = store[key].clone();
                }
                let bytes = serde_json::to_vec_pretty(&data).map_err(|_| "The data could not be prepared")?;
                let written = tokio::task::spawn_blocking(move || write_file(&folder, &bytes)).await;
                written.map_err(|_| "Writing the file was interrupted")??;
                // The file is there; showing it is only a help.
                let _ = ctx.host("host.shell.reveal", json!({"path": file.to_string_lossy()})).await;
                Ok(After::Said(format!("Saved as {FILE}")))
            }
            _ => Ok(After::Redraw),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let mut models: Vec<String> = vec![];
    for name in text(&payload["preferences"], "models").split(',').filter_map(model_name) {
        if !models.iter().any(|known| known == name) {
            models.push(name.to_owned());
        }
    }
    let app = Hugging { token: kit::key(payload, "token", MISSING), models };
    kit::serve(&app, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_fit_an_address() {
        assert_eq!(model_name(" facebook/bart-large-cnn "), Some("facebook/bart-large-cnn"));
        assert_eq!(model_name("gpt2"), Some("gpt2"));
        for bad in ["", "/", "a/b/c", "a/../b", "../x", "a b", "a?x=1", "é"] {
            assert_eq!(model_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn earlier_answers_come_before_the_question() {
        let question = |id: &str, chat: &str, response: &str| json!({"id": id, "conversationId": chat, "prompt": format!("ask {id}"), "response": response});
        let all = [question("4", "a", ""), question("3", "a", "three"), question("2", "b", "other"), question("1", "a", " "), question("0", "a", "zero")];
        let sent: Vec<String> = messages(&all, "4", "rules").iter().map(|message| format!("{}:{}", text(message, "role"), text(message, "content"))).collect();
        assert_eq!(sent, ["system:rules", "user:ask 0", "assistant:zero", "user:ask 3", "assistant:three", "user:ask 4"]);
        assert!(messages(&all, "none", "rules").is_empty());
    }

    #[test]
    fn streamed_lines_are_read() {
        let line = format!("data: {}", json!({"choices": [{"delta": {"content": "При"}}]}));
        assert_eq!(piece(&line, "t"), Ok(Some("При".into())));
        assert_eq!(piece("data: [DONE]", "t"), Ok(None));
        for quiet in ["", ": ping", "event: x", "data: {\"choices\":[]}"] {
            assert_eq!(piece(quiet, "t"), Ok(Some(String::new())), "{quiet}");
        }
        assert!(piece("data: {\"error\":{\"message\":\"overloaded t0k\"}}", "t0k").unwrap_err().message.ends_with("overloaded ***"));
        assert!(piece("data: {half", "t").is_err());
    }

    #[test]
    fn failures_name_the_cause_without_the_token() {
        assert!(explain(401, b"<html>", "tok").settings);
        assert!(explain(402, b"", "tok").message.contains("credits"));
        assert_eq!(explain(422, br#"{"error":"Input tok too long"}"#, "tok").message, "Hugging Face says: Input *** too long");
        assert!(explain(503, br#"{"message":"loading"}"#, "tok").message.ends_with("loading"));
    }

    #[test]
    fn only_files_of_this_extension_are_imported() {
        let good = json!({MARK: true, "version": "1.0", "questions": [{"id": "1"}, {"x": 1}, 7], "models": null});
        assert_eq!(imported(good.to_string().as_bytes()).unwrap(), json!({"questions": [{"id": "1"}], "conversations": [], "models": []}));
        for bad in ["", "[]", "{}", r#"{"raycast-hugging-face":true,"version":"2.0"}"#, r#"{"raycast-hugging-face":true,"version":"1.0","models":{}}"#] {
            assert!(imported(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_conversation_is_named_after_its_first_question() {
        assert_eq!(headline("  Привет\nещё"), "Привет");
        assert_eq!(headline(&"ж".repeat(61)), format!("{}…", "ж".repeat(60)));
        assert_eq!(answer_markdown("![x](https://a.example/y) <img src=z>"), "!\\[x](https://a.example/y) &lt;img src=z>");
    }
}
