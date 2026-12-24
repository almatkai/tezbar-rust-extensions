//! MiniMax: one quick question, or conversations that are saved on this computer.
use crate::{
    kit::{self, Panel},
    talk::{self, Ask, Fault, Job, Phase, Question, Run},
};
use reqwest::header::HeaderValue;
use serde_json::{json, Value};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const DEFAULT_MODEL: &str = "MiniMax-M2.7";
const CONCISE: &str = "Answer briefly and directly, in two or three sentences, unless the user asks for detail.";
const CONTEXT: usize = 100;
const MAX_BODY: usize = 4 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:dispose-session" => return talk::dispose(ctx, payload).await,
        "extension:run-command" => *state = json!({}),
        "extension:load-more" => return Ok(sdk::unchanged()),
        _ => {}
    }
    let (verb, data) = match op {
        "extension:run-command" => ("start".to_owned(), Value::Null),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => Default::default(),
    };
    if verb == "settings" {
        return kit::settings(ctx).await;
    }
    let hint = "Create a key on platform.minimax.io (or platform.minimaxi.com for an account in China) and add it in the extension settings.";
    if let Some(screen) = kit::missing(payload, state, "MiniMax", &[("minimaxApiKey", "API key")], hint) {
        return Ok(screen);
    }
    if command == "ask-ai" && state["chatting"] != true {
        ask(ctx, op, &verb, payload, state).await
    } else {
        chat(ctx, op, &verb, data.as_str().unwrap_or_default(), payload, state).await
    }
}

fn model(payload: &Value) -> String {
    let chosen = kit::preference(payload, "model");
    if chosen.is_empty() { DEFAULT_MODEL.into() } else { chosen }
}

// ---- One question

async fn ask(ctx: &ExtensionContext, op: &str, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let run = talk::run(payload);
    let last = || run.as_ref().map(|r| r.snapshot());
    let text = || last().map(|s| s.text.trim().to_owned()).unwrap_or_default();
    let question = ui::text(state, "question").to_owned();
    match verb {
        "submit" => return send(ctx, payload, state, kit::field(payload, &question_id(state)).trim().to_owned()),
        "again" => return send(ctx, payload, state, question),
        "new" => {
            talk::forget(payload);
            state["form"] = json!(kit::size(&state["form"], 0) + 1);
            return Ok(form(state));
        }
        "stop" => {
            if let Some(run) = &run {
                run.stop().await;
            }
        }
        "copy" => return ui::copy_text(ctx, &text(), "Answer copied").await,
        "copy-question" => return ui::copy_text(ctx, &question, "Question copied").await,
        "paste" => {
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": text()})).await?;
            ui::checked(reply, "Tezbar could not paste the answer")?;
            return Ok(ui::hud("Answer pasted"));
        }
        "chat" => {
            if let Some(last) = last().filter(|s| s.phase != Phase::Working) {
                let id = talk::adopt(ctx, &question, &model(payload), last).await?;
                talk::forget(payload);
                *state = json!({"chatting": true, "chat": id});
                return chat_view(ctx, payload, state).await;
            }
        }
        _ if op == "extension:refresh-session" && run.is_none() => return Ok(sdk::unchanged()),
        _ if op == "extension:search-text-changed" => return Ok(sdk::unchanged()),
        _ => {}
    }
    Ok(match talk::run(payload) {
        Some(run) => answer_view(state, &run),
        None => form(state),
    })
}

fn question_id(state: &Value) -> String {
    format!("question-{}", kit::size(&state["form"], 0))
}

fn form(state: &mut Value) -> Value {
    let mut view = View::default();
    let submit = view.send("Ask AI", "submit", Value::Null);
    let field = json!({"id": question_id(state), "title": "Question", "placeholder": "Ask anything"});
    let root = ui::node("Form", json!({"navigationTitle": "Ask AI", "actionIds": [submit]}), vec![ui::node("Form.TextArea", field, vec![])]);
    kit::show(view, state, "Ask AI", root)
}

fn send(ctx: &ExtensionContext, payload: &Value, state: &mut Value, text: String) -> CoreResult {
    if text.is_empty() {
        return Err("Type a question first".into());
    }
    if text.len() > talk::MAX_TEXT {
        return Err("This question is too long. Shorten it to about 100,000 characters.".into());
    }
    if let Some(run) = talk::run(payload).filter(|r| r.working()) {
        return Ok(answer_view(state, &run));
    }
    let question = Question { model: model(payload), text: text.clone(), preferences: payload["preferences"].clone(), ..Question::default() };
    let run = talk::start(ctx, payload, Default::default(), question, service)?;
    state["question"] = json!(text);
    Ok(answer_view(state, &run))
}

fn answer_view(state: &mut Value, run: &Run) -> Value {
    let now = run.snapshot();
    let (working, any) = (now.phase == Phase::Working, !now.text.trim().is_empty());
    let mut view = View::default();
    let mut actions = vec![];
    if working {
        actions.push(view.act("Stop", "stop", Value::Null));
    }
    if let Phase::Failed(fault) = &now.phase {
        if fault.key {
            actions.push(view.act("Open Settings", "settings", Value::Null));
        }
        actions.push(view.act("Try Again", "again", Value::Null));
    }
    if !working && any {
        actions.push(view.act("Copy Answer", "copy", Value::Null));
        actions.push(view.act("Paste Answer", "paste", Value::Null));
        actions.push(view.act("Continue in Chat", "chat", Value::Null));
    }
    if !working {
        actions.push(view.act("New Question", "new", Value::Null));
    }
    actions.push(view.act("Copy Question", "copy-question", Value::Null));
    let markdown = match (&now.phase, any) {
        (Phase::Failed(fault), false) => format!("# MiniMax did not answer\n\n{}", ui::escape_markdown(&fault.text)),
        (Phase::Stopped, false) => "Stopped before the answer began.".into(),
        (_, false) => "Waiting for MiniMax…".into(),
        (phase, true) => format!("{}{}", kit::answer_markdown(&now.text), talk::footnote(phase, now.note.as_deref())),
    };
    let question = ui::clean_line(ui::text(state, "question"), 1000);
    let mut root = ui::node("Detail", json!({"markdown": markdown, "isLoading": working, "actionIds": actions}), vec![]);
    root["metadata"] = kit::metadata("Detail", vec![kit::label("Detail", "Question", &question)]);
    kit::show(view, state, "Ask AI", root)
}

// ---- Conversations

async fn chat(ctx: &ExtensionContext, op: &str, verb: &str, id: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:search-text-changed" => talk::typed(state, payload),
        "extension:refresh-session" if state["screen"] == "compose" => return Ok(sdk::unchanged()),
        _ => {}
    }
    let screen = state["screen"].take();
    match verb {
        "start" => {
            let store = talk::open(ctx).await?;
            state["chat"] = store["current"].clone();
        }
        "refresh" => {
            talk::open(ctx).await?;
        }
        "send" => match talk::draft(state) {
            Some(text) => {
                post(ctx, payload, state, Ask { chat: id, text: &text, again: None, model: "", context: CONTEXT }).await?;
                talk::use_draft(state);
            }
            // A second press on Enter while the first message is being answered.
            None if talk::working(payload) => {}
            None => return Ok(talk::compose(state, "Send Message", id)),
        },
        "compose" => return Ok(talk::compose(state, "Send Message", id)),
        "compose-send" => {
            let text = talk::composed(payload, state);
            // On a failure the typed text stays on the screen.
            post(ctx, payload, state, Ask { chat: id, text: &text, again: None, model: "", context: CONTEXT }).await?;
        }
        "again" => {
            let store = talk::load(ctx).await?;
            if let Some(turn) = talk::find(&store, id).and_then(|c| talk::turns(c).last()) {
                let ask = Ask { chat: id, text: ui::text(turn, "asked"), again: turn["id"].as_str(), model: "", context: CONTEXT };
                post(ctx, payload, state, ask).await?;
            }
        }
        "stop" => {
            if let Some(run) = talk::run(payload) {
                run.stop().await;
            }
        }
        "open" => {
            choose(ctx, state, id).await?;
            // The text in the search bar was meant for the list, not as a message.
            talk::use_draft(state);
        }
        "new" => {
            choose(ctx, state, "").await?;
            talk::use_draft(state);
        }
        "copy" | "copy-all" => {
            let store = talk::load(ctx).await?;
            let chat = talk::find(&store, id).unwrap_or(&Value::Null);
            return if verb == "copy" {
                ui::copy_text(ctx, talk::last_answer(chat), "Answer copied").await
            } else {
                ui::copy_text(ctx, &talk::transcript(chat, "MiniMax"), "Conversation copied").await
            };
        }
        "delete" => {
            let store = talk::load(ctx).await?;
            let name = talk::find(&store, id).map(|c| ui::text(c, "title").to_owned()).unwrap_or_default();
            if !kit::confirm(ctx, &format!("Delete \"{name}\"?"), "The conversation is deleted from this computer.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let store = talk::remove(ctx, payload, id).await?;
            if state["chat"] == id {
                // The next conversation takes its place.
                let next = talk::chats(&store).first().map(|c| ui::text(c, "id").to_owned()).unwrap_or_default();
                choose(ctx, state, &next).await?;
            }
            return Ok(kit::with_notice(chat_view(ctx, payload, state).await?, "Conversation deleted", true));
        }
        "" if op == "extension:invoke-action" => state["screen"] = screen,
        _ => {}
    }
    chat_view(ctx, payload, state).await
}

async fn post(ctx: &ExtensionContext, payload: &Value, state: &mut Value, ask: Ask<'_>) -> Result<(), String> {
    let model = model(payload);
    state["chat"] = json!(talk::post(ctx, payload, Ask { model: &model, ..ask }, service).await?);
    Ok(())
}

async fn choose(ctx: &ExtensionContext, state: &mut Value, id: &str) -> Result<(), String> {
    state["chat"] = json!(id);
    let id = id.to_owned();
    talk::change(ctx, move |store| store["current"] = json!(id)).await.map(|_| ())
}

/// The conversation in use is the first row, so that Enter always continues it.
async fn chat_view(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let store = talk::load(ctx).await?;
    let run = talk::run(payload);
    let current = talk::find(&store, ui::text(state, "chat"));
    let writing = talk::draft(state).is_some();
    let mut view = View::default();

    let send = view.act("Send Message", "send", "");
    let longer = view.act("Write a Longer Message", "compose", "");
    let mut fresh = ui::list_item("new-chat", "New Chat", "", None, vec![send, longer]);
    kit::panel(&mut fresh, "# New chat\n\nType a message in the search bar and press Enter.", vec![]);

    let mut row = |chat: &Value, open: bool| {
        let id = ui::text(chat, "id");
        let turns = talk::turns(chat);
        let shown = turns.last().map(|t| talk::shown(t, run.as_ref(), 200_000));
        let (busy, incomplete) = shown.as_ref().map_or((false, false), |s| (s.busy, s.incomplete));
        let mut actions = vec![];
        if !open && !writing {
            actions.push(view.act("Open Chat", "open", id));
        } else if open && incomplete && !writing {
            actions.push(view.act("Ask Again", "again", id));
        }
        actions.push(view.act("Send Message", "send", id));
        if busy {
            actions.push(view.act("Stop", "stop", id));
        }
        actions.push(view.act("Copy Last Answer", "copy", id));
        actions.push(view.act("Copy Conversation", "copy-all", id));
        if !open && writing {
            actions.push(view.act("Open Chat", "open", id));
        } else if open && (writing || !incomplete) && !busy {
            actions.push(view.act("Ask Again", "again", id));
        }
        actions.push(view.act("Write a Longer Message", "compose", id));
        actions.push(view.act("New Chat", "new", Value::Null));
        actions.push(view.act("Delete Conversation", "delete", id));
        actions.push(view.act("Open Settings", "settings", Value::Null));
        // The newest exchange is on top, where it can be read without scrolling.
        let (count, bytes) = if open { (usize::MAX, 8000) } else { (1, 2000) };
        let latest = shown.map(|s| if open { s.markdown } else { kit::clip(&s.markdown, bytes) });
        let earlier = turns.iter().rev().skip(1).take(count.min(60) - 1).map(|t| talk::shown(t, run.as_ref(), bytes).markdown);
        let markdown = latest.into_iter().chain(earlier).collect::<Vec<_>>().join("\n\n---\n\n");
        let mut item = ui::list_item(id, ui::text(chat, "title"), "", None, actions);
        let status = if busy { "Answering" } else if incomplete { "Incomplete" } else { "" };
        let time = kit::local_time(&chat["updated"]).unwrap_or_default();
        kit::accessories(&mut item, &[status, &kit::plural(turns.len(), "question"), &time]);
        kit::panel(&mut item, &markdown, vec![]);
        item
    };
    let mut sections = vec![];
    if let Some(chat) = current {
        sections.push(ui::section("Current Chat", vec![row(chat, true)]));
    }
    let history: Vec<Value> = talk::chats(&store).iter().filter(|c| current.is_none_or(|now| now["id"] != c["id"])).map(|c| row(c, false)).collect();
    sections.push(ui::section("Start", vec![fresh]));
    if !history.is_empty() {
        sections.push(ui::section("History", history));
    }
    let props = json!({
        "navigationTitle": format!("AI Chat · {}", model(payload)),
        "searchBarPlaceholder": "Type a message",
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": true,
        "isLoading": run.is_some_and(|r| r.working()),
    });
    Ok(kit::show(view, state, "AI Chat", ui::node("List", props, sections)))
}

// ---- The service

fn service(ctx: ExtensionContext, run: Arc<Run>, question: Question) -> Job {
    Box::pin(async move { answer(&ctx, &run, &question).await })
}

fn endpoint(settings: &Value) -> &'static str {
    match ui::text(settings, "apiEndpoint") {
        "china" => "https://api.minimaxi.com/v1/chat/completions",
        _ => "https://api.minimax.io/v1/chat/completions",
    }
}

fn body(question: &Question) -> Value {
    let settings = &question.preferences;
    let on = |name: &str| settings[name] == true;
    let own = ui::text(settings, "systemPrompt").trim();
    let system: Vec<&str> = on("conciseMode").then_some(CONCISE).into_iter().chain((!own.is_empty()).then_some(own)).collect();
    let mut messages = vec![];
    if !system.is_empty() {
        messages.push(json!({"role": "system", "content": system.join("\n\n")}));
    }
    for (asked, answered) in &question.before {
        messages.push(json!({"role": "user", "content": asked}));
        messages.push(json!({"role": "assistant", "content": answered}));
    }
    messages.push(json!({"role": "user", "content": question.text}));
    json!({
        "model": question.model,
        "messages": messages,
        "temperature": kit::number(&settings["temperature"]).filter(|n| *n > 0.0).unwrap_or(0.7),
        "max_tokens": kit::number(&settings["maxTokens"]).filter(|n| *n >= 1.0).unwrap_or(4096.0) as u64,
        "stream": on("streamResponses"),
    })
}

/// Explains a refusal. MiniMax also reports some with the status 200 and a code in `base_resp`.
fn refusal(status: u16, body: &Value, key: &str) -> Option<Fault> {
    let code = body["base_resp"]["status_code"].as_i64().unwrap_or(0);
    if (200..300).contains(&status) && code == 0 && body["error"].is_null() {
        return None;
    }
    let words = ui::text(&body["base_resp"], "status_msg");
    let said = if words.is_empty() { kit::said(body, &[key]) } else { kit::said(&json!({"message": words}), &[key]) };
    Some(match (status, code) {
        (401 | 403, _) | (_, 1004 | 2049) => {
            Fault::key("MiniMax rejected the API key. Check the key and the API Endpoint in the extension settings: each region has its own keys.")
        }
        (429, _) | (_, 1002 | 1039 | 2045) => "MiniMax is limiting your requests. Wait a moment and try again.".into(),
        (_, 1008) => "Your MiniMax balance is used up.".into(),
        (500..=599, _) => format!("MiniMax is having problems (HTTP {status}). Try again later.").into(),
        _ if said.is_empty() => format!("MiniMax refused the request (HTTP {status}).").into(),
        _ => format!("MiniMax refused the request: {said}").into(),
    })
}

/// Removes `<think>…</think>` from an answer, whatever the borders of its pieces are.
#[derive(Default)]
struct Thoughts {
    held: String,
    inside: bool,
}

impl Thoughts {
    /// The part of the answer that is certain now.
    fn push(&mut self, piece: &str) -> String {
        self.held.push_str(piece);
        let mut out = String::new();
        loop {
            let tag = if self.inside { "</think>" } else { "<think>" };
            let found = self.held.find(tag);
            // Without the tag, only its possible beginning at the very end is kept back.
            let open = || (1..tag.len()).rev().find(|n| self.held.ends_with(&tag[..*n])).unwrap_or(0);
            let end = found.unwrap_or_else(|| self.held.len() - open());
            let before: String = self.held.drain(..end).collect();
            if !self.inside {
                out.push_str(&before);
            }
            if found.is_none() {
                return out;
            }
            self.held.drain(..tag.len());
            self.inside = !self.inside;
        }
    }

    fn rest(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if self.inside { String::new() } else { held }
    }
}

/// The complete lines in a stream of bytes.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let end = self.0.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let whole: Vec<u8> = self.0.drain(..end).collect();
        String::from_utf8_lossy(&whole).lines().map(str::to_owned).collect()
    }
}

/// Takes in what one event adds. Returns whether the answer is complete.
fn take(run: &Run, thoughts: &mut Thoughts, choice: &Value, text: &Value) -> Result<bool, Fault> {
    let mut new = thoughts.push(text.as_str().unwrap_or_default());
    if run.snapshot().text.is_empty() {
        new = new.trim_start().to_owned();
    }
    if !new.is_empty() {
        run.append(&new)?;
    }
    let reason = choice["finish_reason"].as_str().filter(|r| !r.is_empty());
    if reason == Some("length") {
        if run.snapshot().text.is_empty() {
            return Err("The model used all Max Tokens before it began to answer. Choose more in the extension settings.".into());
        }
        run.note("The answer reached the Max Tokens in the settings.");
    }
    Ok(reason.is_some())
}

async fn answer(ctx: &ExtensionContext, run: &Run, question: &Question) -> Result<(), Fault> {
    let key = ui::text(&question.preferences, "minimaxApiKey").trim().to_owned();
    let body = body(question);
    let mut response = send_request(endpoint(&question.preferences), &key, &body).await?;
    let status = response.status().as_u16();
    let mut thoughts = Thoughts::default();
    let streamed = response.headers().get("content-type").and_then(|t| t.to_str().ok()).is_some_and(|t| t.contains("event-stream"));
    if status != 200 || !streamed {
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err("MiniMax sent more than Tezbar accepts at once.".into());
            }
        }
        let reply: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if let Some(fault) = refusal(status, &reply, &key) {
            return Err(fault);
        }
        let choice = &reply["choices"][0];
        if !choice["message"].is_object() {
            return Err("MiniMax sent an answer Tezbar could not read.".into());
        }
        take(run, &mut thoughts, choice, &choice["message"]["content"])?;
        return run.append(&thoughts.rest());
    }
    let mut lines = Lines::default();
    let (mut finished, mut dirty, mut drawn) = (false, false, None::<Instant>);
    loop {
        let wait = drawn.map_or(Duration::ZERO, |at| REDRAW.saturating_sub(at.elapsed()));
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk,
            _ = tokio::time::sleep(wait), if dirty => {
                (dirty, drawn) = (false, Some(Instant::now()));
                let _ = ctx.invalidate();
                continue;
            }
        };
        // The last line may lack its end.
        let (ready, ended) = match chunk {
            Ok(Some(bytes)) => (lines.push(&bytes), false),
            Ok(None) | Err(_) => (lines.push(b"\n"), true),
        };
        if lines.0.len() > MAX_BODY {
            return Err("MiniMax sent more than Tezbar accepts at once.".into());
        }
        for data in ready.iter().filter_map(|line| line.trim().strip_prefix("data:")).map(str::trim) {
            if data == "[DONE]" {
                finished = true;
                continue;
            }
            // Half an event at a cut is reported by the missing end.
            let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
            if let Some(fault) = refusal(200, &event, &key) {
                return Err(fault);
            }
            let choice = &event["choices"][0];
            finished |= take(run, &mut thoughts, choice, &choice["delta"]["content"])?;
            dirty = true;
        }
        if ended {
            break;
        }
    }
    run.append(&thoughts.rest())?;
    if finished { Ok(()) } else { Err("The connection ended before the answer was complete.".into()) }
}

async fn send_request(url: &str, key: &str, body: &Value) -> Result<reqwest::Response, Fault> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(120))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client.")?;
    let mut header = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Fault::key("The API key contains characters a key cannot have."))?;
    header.set_sensitive(true);
    client.post(address(url)).header("Authorization", header).json(body).send().await.map_err(|error| {
        if error.is_timeout() {
            "MiniMax took too long to answer. Try again.".into()
        } else {
            "Could not reach MiniMax. Check your connection.".into()
        }
    })
}

/// Tests only: the same rerouting as `web::Request`, which cannot stream.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) if origin.starts_with("http://127.0.0.1:") => format!("{origin}/{}", url.trim_start_matches("https://")),
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thoughts_are_removed_at_any_border() {
        let text = "<think>план 👋</think>Ответ <b> a < b <think>more</think>конец <thin";
        for size in 1..15 {
            let mut thoughts = Thoughts::default();
            let letters: Vec<char> = text.chars().collect();
            let mut out: String = letters.chunks(size).map(|c| thoughts.push(&c.iter().collect::<String>())).collect();
            out += &thoughts.rest();
            assert_eq!(out, "Ответ <b> a < b конец <thin", "pieces of {size}");
        }
        let mut open = Thoughts::default();
        assert_eq!(open.push("a<think>never closed") + &open.rest(), "a");
    }

    #[test]
    fn lines_survive_any_border() {
        let wire = "data: Привет\r\n\r\ndata: 👋\n";
        for size in 1..9 {
            let mut lines = Lines::default();
            let got: Vec<String> = wire.as_bytes().chunks(size).flat_map(|c| lines.push(c)).filter(|l| !l.is_empty()).collect();
            assert_eq!(got, ["data: Привет", "data: 👋"], "pieces of {size}");
        }
    }

    #[test]
    fn the_request_follows_the_settings() {
        let mut question = Question {
            model: "MiniMax-M2.5".into(),
            before: vec![("a".into(), "b".into())],
            text: "c".into(),
            preferences: json!({"conciseMode": true, "systemPrompt": " Be kind ", "temperature": "1.0", "maxTokens": "2048", "streamResponses": true}),
        };
        let sent = body(&question);
        let roles: Vec<&str> = kit::list(&sent["messages"]).iter().map(|m| ui::text(m, "role")).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert_eq!(sent["messages"][0]["content"], format!("{CONCISE}\n\nBe kind"));
        assert_eq!((&sent["temperature"], &sent["max_tokens"], &sent["stream"]), (&json!(1.0), &json!(2048), &json!(true)));
        question.preferences = json!({"temperature": "x", "conciseMode": false});
        let sent = body(&question);
        assert_eq!((&sent["temperature"], &sent["max_tokens"], &sent["stream"]), (&json!(0.7), &json!(4096), &json!(false)));
        assert_eq!(sent["messages"][0]["role"], "user");
        assert!(endpoint(&json!({"apiEndpoint": "china"})).contains("minimaxi.com"));
        assert!(endpoint(&Value::Null).contains("minimax.io"));
    }

    #[test]
    fn refusals_are_specific_and_never_contain_the_key() {
        assert_eq!(refusal(200, &json!({"base_resp": {"status_code": 0}, "choices": []}), "k"), None);
        assert!(refusal(401, &Value::Null, "k").unwrap().key);
        assert!(refusal(200, &json!({"base_resp": {"status_code": 1004, "status_msg": "x"}}), "k").unwrap().key);
        assert!(refusal(200, &json!({"base_resp": {"status_code": 1008}}), "k").unwrap().text.contains("balance"));
        assert!(refusal(429, &Value::Null, "k").unwrap().text.contains("limiting"));
        let said = refusal(400, &json!({"error": {"message": "Bad SECRET value"}}), "SECRET").unwrap();
        assert!(said.text.contains("Bad [hidden] value") && !said.key, "{said:?}");
    }
}
