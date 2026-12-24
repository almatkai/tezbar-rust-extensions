//! The Gemini REST API: model list, one-shot requests and streamed answers.
//!
//! The key travels only in the `x-goog-api-key` header. Nothing here puts it, or a raw
//! response body, into an error.
use crate::kit;
use reqwest::header::HeaderValue;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web};
use tokio::sync::Notify;

const ROOT: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_MODEL: &str = "gemini-3.5-flash-lite";
const MAX_ANSWER: usize = 400_000;
const MAX_EVENT: usize = 4 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

/// Retired models and Google's replacements, from the public deprecation table.
const REPLACED: &[(&str, &str)] = &[
    ("gemini-4-argon", "gemini-4-carbon"),
    ("gemini-3.7-flash", "gemini-3.8-flash"),
    ("gemini-3.5-flash", "gemini-3.6-flash"),
    ("gemini-3-flash-preview", "gemini-3.6-flash"),
    ("gemini-3-pro-preview", "gemini-3.1-pro-preview"),
    ("gemini-3.1-flash-lite-preview", "gemini-3.1-flash-lite"),
    ("gemini-2.5-pro", "gemini-3.8-flash"),
    ("gemini-2.5-flash", "gemini-3.5-flash-lite"),
    ("gemini-2.5-flash-lite", "gemini-3.5-flash-lite"),
    ("gemini-2.0-flash", "gemini-3.6-flash"),
    ("gemini-2.0-flash-001", "gemini-3.6-flash"),
    ("gemini-2.0-flash-lite", "gemini-3.1-flash-lite"),
    ("gemini-2.0-flash-lite-001", "gemini-3.1-flash-lite"),
];

pub fn current_model(name: &str) -> String {
    let replaced = REPLACED.iter().find(|(old, _)| *old == name).map(|(_, new)| *new);
    let name = replaced.unwrap_or(name);
    let valid = (1..=100).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    (if valid { name } else { DEFAULT_MODEL }).to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Key,
    Model,
    Blocked,
    Cut,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: Kind,
    pub text: String,
}

fn fault(kind: Kind, text: impl Into<String>) -> Fault {
    Fault { kind, text: text.into() }
}

/// Explains a failed status. Google reports a bad key as 400, so the body matters.
fn explain(status: u16, body: &[u8], key: &str) -> Fault {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    // Some answers wrap the error object in an array.
    let error = if body.is_array() { &body[0]["error"] } else { &body["error"] };
    let said = ui::text(error, "message");
    let bad_key = kit::list(&error["details"]).iter().any(|d| d["reason"] == "API_KEY_INVALID")
        || said.contains("API key not valid");
    match status {
        _ if bad_key => fault(Kind::Key, "Google rejected the API key. Check it in the extension settings."),
        401 | 403 => fault(Kind::Key, "This API key may not use the Gemini API. Check it in the extension settings."),
        404 => fault(Kind::Model, "Google does not offer this model to your key. Choose another default model."),
        429 => fault(Kind::Other, "You have reached the Gemini rate limit or quota. Try again in a moment."),
        503 => fault(Kind::Other, "The model is overloaded. Try again in a moment, or choose another model."),
        500..=599 => fault(Kind::Other, format!("Gemini is having problems (HTTP {status}). Try again later.")),
        _ if said.is_empty() => fault(Kind::Other, format!("Gemini refused the request (HTTP {status}).")),
        _ => {
            let said = ui::clean_line(said, 300);
            let said = if key.is_empty() { said } else { said.replace(key, "[key]") };
            fault(Kind::Other, format!("Gemini refused the request: {said}"))
        }
    }
}

fn blocked(reason: &str) -> Fault {
    let why = match reason {
        "SAFETY" | "IMAGE_SAFETY" => "its safety filter matched",
        "RECITATION" => "the answer repeated protected text",
        "BLOCKLIST" => "it contains a blocked term",
        "PROHIBITED_CONTENT" => "it is prohibited content",
        "SPII" => "it may contain personal data",
        _ => "no reason was given",
    };
    fault(Kind::Blocked, format!("Gemini blocked this request: {why}. Rephrase it, or change the safety threshold in the settings."))
}

/// What one streamed event adds.
#[derive(Default)]
struct Progress {
    text: String,
    finished: bool,
    note: Option<String>,
}

fn read_event(data: &str, key: &str) -> Result<Progress, Fault> {
    let event: Value = serde_json::from_str(data)
        .map_err(|_| fault(Kind::Other, "Gemini sent an answer Tezbar could not read."))?;
    if event["error"].is_object() {
        let status = event["error"]["code"].as_u64().and_then(|n| u16::try_from(n).ok()).unwrap_or(500);
        return Err(explain(status, data.as_bytes(), key));
    }
    if let Some(reason) = event["promptFeedback"]["blockReason"].as_str() {
        return Err(blocked(reason));
    }
    let candidate = &event["candidates"][0];
    let mut progress = Progress::default();
    for part in kit::list(&candidate["content"]["parts"]) {
        // A thinking model may send its notes; they are not the answer.
        if part["thought"] != true {
            progress.text.push_str(ui::text(part, "text"));
        }
    }
    match candidate["finishReason"].as_str() {
        None | Some("FINISH_REASON_UNSPECIFIED") => {}
        Some("STOP") => progress.finished = true,
        Some("MAX_TOKENS") => {
            progress.finished = true;
            progress.note = Some("The answer reached the model's length limit.".into());
        }
        Some(reason @ ("SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "IMAGE_SAFETY")) => {
            return Err(blocked(reason));
        }
        Some(_) => return Err(fault(Kind::Cut, "Gemini stopped before the answer was complete.")),
    }
    Ok(progress)
}

/// Splits server-sent events out of a byte stream, whatever the chunk borders are.
#[derive(Default)]
struct Events {
    buffer: Vec<u8>,
    data: String,
}

impl Events {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>, Fault> {
        self.buffer.extend_from_slice(bytes);
        let mut out = vec![];
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            out.extend(self.line(&line));
        }
        if self.buffer.len() + self.data.len() > MAX_EVENT {
            return Err(fault(Kind::Other, "Gemini sent more than Tezbar accepts at once."));
        }
        Ok(out)
    }

    fn line(&mut self, line: &[u8]) -> Option<String> {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return (!self.data.is_empty()).then(|| std::mem::take(&mut self.data));
        }
        if let Some(data) = line.strip_prefix("data:") {
            if !self.data.is_empty() {
                self.data.push('\n');
            }
            self.data.push_str(data.trim_start());
        }
        None
    }

    /// The last event, when the stream ended without the usual blank line. Half an event is
    /// not valid JSON and is dropped: the missing finish reason reports the cut.
    fn rest(&mut self) -> Option<String> {
        let line = std::mem::take(&mut self.buffer);
        self.line(&line);
        let data = std::mem::take(&mut self.data);
        serde_json::from_str::<Value>(&data).is_ok().then_some(data)
    }
}

#[derive(Clone)]
pub struct Image {
    pub mime: &'static str,
    pub data: String,
}

/// Everything needed to send a question again.
#[derive(Clone, Default)]
pub struct Question {
    pub model: String,
    pub system: String,
    /// Earlier turns: what the user asked, what the model answered.
    pub before: Vec<(String, String)>,
    pub text: String,
    pub images: Vec<Image>,
    pub threshold: String,
}

impl Question {
    fn body(&self) -> Value {
        let mut contents = vec![];
        for (asked, answered) in &self.before {
            contents.push(json!({"role": "user", "parts": [{"text": asked}]}));
            contents.push(json!({"role": "model", "parts": [{"text": answered}]}));
        }
        let mut parts: Vec<Value> = self
            .images
            .iter()
            .map(|i| json!({"inlineData": {"mimeType": i.mime, "data": i.data}}))
            .collect();
        if !self.text.is_empty() {
            parts.push(json!({"text": self.text}));
        }
        contents.push(json!({"role": "user", "parts": parts}));
        let threshold = match self.threshold.as_str() {
            known @ ("BLOCK_NONE" | "BLOCK_MEDIUM_AND_ABOVE" | "BLOCK_LOW_AND_ABOVE") => known,
            _ => "BLOCK_ONLY_HIGH",
        };
        let safety: Vec<Value> = ["HATE_SPEECH", "HARASSMENT", "SEXUALLY_EXPLICIT", "DANGEROUS_CONTENT"]
            .iter()
            .map(|c| json!({"category": format!("HARM_CATEGORY_{c}"), "threshold": threshold}))
            .collect();
        let mut body = json!({"contents": contents, "safetySettings": safety});
        if !self.system.is_empty() {
            body["systemInstruction"] = json!({"parts": [{"text": self.system}]});
        }
        body
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Working,
    Done,
    Stopped,
    Failed(Fault),
}

#[derive(Clone)]
pub struct Snapshot {
    pub text: String,
    pub phase: Phase,
    pub note: Option<String>,
}

/// One answer while it arrives. The view reads it, the background task writes it.
pub struct Run {
    /// The chat message this answers; empty for a single question.
    pub target: (String, String),
    now: Mutex<Snapshot>,
    stop: Notify,
}

impl Run {
    pub fn snapshot(&self) -> Snapshot {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn working(&self) -> bool {
        self.snapshot().phase == Phase::Working
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }

    pub fn set(&self, change: impl FnOnce(&mut Snapshot)) {
        change(&mut self.now.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// Starts a streamed answer. `save` stores the outcome; the view shows it afterwards.
pub fn start<F, S>(
    ctx: &ExtensionContext,
    question: Question,
    key: String,
    target: (String, String),
    save: S,
) -> Result<Arc<Run>, String>
where
    S: FnOnce(ExtensionContext, Snapshot) -> F + Send + 'static,
    F: std::future::Future<Output = Option<String>> + Send + 'static,
{
    let run = Arc::new(Run {
        target,
        now: Mutex::new(Snapshot { text: String::new(), phase: Phase::Working, note: None }),
        stop: Notify::new(),
    });
    let (own, session) = (run.clone(), ctx.clone());
    ctx.spawn(async move {
        let outcome = tokio::select! {
            biased;
            _ = own.stop.notified() => Ok(Phase::Stopped),
            result = stream(&session, &own, &question, &key) => result.map(|()| Phase::Done),
        };
        let phase = outcome.unwrap_or_else(Phase::Failed);
        let mut last = own.snapshot();
        last.phase = phase.clone();
        let problem = save(session.clone(), last).await;
        own.set(|now| {
            now.phase = phase;
            now.note = problem.or(now.note.take());
        });
        let _ = session.invalidate();
        // A redraw that met a running action was skipped; ask once more.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = session.invalidate();
    })?;
    Ok(run)
}

async fn stream(ctx: &ExtensionContext, run: &Run, question: &Question, key: &str) -> Result<(), Fault> {
    let url = format!("{ROOT}/models/{}:streamGenerateContent?alt=sse", question.model);
    let mut response = send(&url, key, &question.body()).await?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let mut body = vec![];
        while let Ok(Some(chunk)) = response.chunk().await {
            body.extend_from_slice(&chunk);
            if body.len() > 64 * 1024 {
                break;
            }
        }
        return Err(explain(status, &body, key));
    }
    let mut events = Events::default();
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
        let (ready, ended) = match chunk {
            Ok(Some(bytes)) => (events.push(&bytes)?, false),
            Ok(None) | Err(_) => (events.rest().into_iter().collect(), true),
        };
        for data in ready {
            let progress = read_event(&data, key)?;
            finished |= progress.finished;
            dirty |= !progress.text.is_empty();
            let mut full = false;
            run.set(|now| {
                now.text.push_str(&progress.text);
                now.note = progress.note.or(now.note.take());
                full = now.text.len() > MAX_ANSWER;
            });
            if full {
                return Err(fault(Kind::Cut, "The answer is longer than Tezbar shows. Ask for a shorter one."));
            }
        }
        if ended {
            break;
        }
    }
    if !finished {
        return Err(fault(Kind::Cut, "The connection ended before the answer was complete."));
    }
    if run.snapshot().text.trim().is_empty() {
        return Err(fault(Kind::Other, "Gemini returned an empty answer. Try again or rephrase."));
    }
    Ok(())
}

async fn send(url: &str, key: &str, body: &Value) -> Result<reqwest::Response, Fault> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(90))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or_else(|| fault(Kind::Other, "Could not start the HTTP client."))?;
    let mut header = HeaderValue::from_str(key)
        .map_err(|_| fault(Kind::Key, "The API key contains characters a key cannot have. Check it in the extension settings."))?;
    header.set_sensitive(true);
    client.post(address(url)).header("x-goog-api-key", header).json(body).send().await.map_err(|error| {
        fault(Kind::Other, if error.is_timeout() {
            "Gemini took too long to answer. Try again."
        } else {
            "Could not reach Gemini. Check your connection."
        })
    })
}

/// Tests only: the same rerouting as `web::Request`, which cannot stream.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        Ok(origin) if origin.starts_with("http://127.0.0.1:") => {
            format!("{origin}/{}", url.trim_start_matches("https://"))
        }
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

/// A short title for a chat, or `None` when that fails; a title is never worth an error.
pub async fn chat_title(key: &str, model: &str, first: &str) -> Option<String> {
    let question = Question {
        system: "Name the topic of the message in at most six words, in the language of the message. Reply with the name only and do not answer the message.".into(),
        text: kit::clip(first, 4000),
        ..Question::default()
    };
    let url = format!("{ROOT}/models/{model}:generateContent");
    let reply = web::Request::post(url, question.body())
        .header("x-goog-api-key", key)
        .timeout(20)
        .json()
        .await
        .ok()?;
    let text: String = kit::list(&reply["candidates"][0]["content"]["parts"])
        .iter()
        .filter(|p| p["thought"] != true)
        .map(|p| ui::text(p, "text"))
        .collect();
    let line = ui::clean_line(&text, 400);
    let title: String = line.trim_matches(['"', '\'', '`', '*', '«', '»', '“', '”', ' ', '.']).chars().take(60).collect();
    (!title.trim().is_empty()).then(|| title.trim().to_owned())
}

/// `(name, title)` of every current model that can answer text, sorted by title.
pub async fn models(key: &str) -> Result<Vec<(String, String)>, Fault> {
    let (mut found, mut page) = (vec![], String::new());
    for _ in 0..10 {
        let mut url = format!("{ROOT}/models?pageSize=100");
        if !page.is_empty() {
            url.push_str(&format!("&pageToken={}", sdk::encode_component(&page)));
        }
        let reply = web::Request::get(url)
            .header("x-goog-api-key", key)
            .send()
            .await
            .map_err(|text| fault(Kind::Other, text))?;
        if !reply.ok() {
            return Err(explain(reply.status, &reply.body, key));
        }
        let data = reply.json().map_err(|text| fault(Kind::Other, text))?;
        found.extend(usable(&data["models"]));
        page = ui::text(&data, "nextPageToken").to_owned();
        if page.is_empty() {
            break;
        }
    }
    found.sort_by_key(|(_, title)| title.to_lowercase());
    found.dedup();
    Ok(found)
}

fn usable(models: &Value) -> Vec<(String, String)> {
    kit::list(models)
        .iter()
        .filter(|m| kit::list(&m["supportedGenerationMethods"]).iter().any(|a| a == "generateContent"))
        .filter_map(|m| {
            let name = ui::text(m, "name").trim_start_matches("models/");
            let title = ui::clean_line(ui::text(m, "displayName"), 120);
            (!name.is_empty() && current_model(name) == name)
                .then(|| (name.to_owned(), if title.is_empty() { name.to_owned() } else { title }))
        })
        .collect()
}

/// Answers are Markdown. Remote images are turned into plain text, outside code, so that an
/// answer cannot make Tezbar load an address.
pub fn answer_markdown(text: &str) -> String {
    let (mut out, mut fence) = (String::with_capacity(text.len()), None::<String>);
    for line in text.split_inclusive('\n') {
        let bare = line.trim_start();
        let mark = bare.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run: String = bare.chars().take_while(|c| Some(*c) == mark).collect();
        if let Some(open) = &fence {
            if run.starts_with(open.as_str()) && bare[run.len()..].trim().is_empty() {
                fence = None;
            }
            out.push_str(line);
        } else if run.len() >= 3 {
            fence = Some(run);
            out.push_str(line);
        } else {
            for (i, piece) in line.split('`').enumerate() {
                if i > 0 {
                    out.push('`');
                }
                if i % 2 == 0 {
                    out.push_str(&piece.replace("![", "!\\[").replace("<img", "&lt;img").replace("<IMG", "&lt;IMG"));
                } else {
                    out.push_str(piece);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(text: &str) -> String {
        json!({"candidates": [{"content": {"parts": [{"text": text}]}}]}).to_string()
    }

    #[test]
    fn events_survive_any_chunk_border() {
        let wire = format!("data: {}\r\n\r\n: note\r\ndata: {}\r\n\r\n", event("Привет "), event("👋"));
        for size in 1..12 {
            let mut events = Events::default();
            let mut text = String::new();
            for chunk in wire.as_bytes().chunks(size) {
                for data in events.push(chunk).unwrap() {
                    text += &read_event(&data, "").unwrap().text;
                }
            }
            assert_eq!(text, "Привет 👋", "chunk size {size}");
            assert!(events.rest().is_none());
        }
    }

    #[test]
    fn the_last_event_may_lack_a_blank_line_but_half_an_event_is_dropped() {
        let mut events = Events::default();
        assert!(events.push(format!("data: {}", event("end")).as_bytes()).unwrap().is_empty());
        assert_eq!(read_event(&events.rest().unwrap(), "").unwrap().text, "end");
        events.push(b"data: {\"candidates\": [{\"con").unwrap();
        assert!(events.rest().is_none());
    }

    #[test]
    fn blocked_and_unfinished_answers_are_told_apart() {
        let prompt = json!({"promptFeedback": {"blockReason": "SAFETY"}}).to_string();
        assert_eq!(read_event(&prompt, "").err().unwrap().kind, Kind::Blocked);
        let answer = |reason: &str| json!({"candidates": [{"finishReason": reason}]}).to_string();
        assert_eq!(read_event(&answer("PROHIBITED_CONTENT"), "").err().unwrap().kind, Kind::Blocked);
        assert_eq!(read_event(&answer("OTHER"), "").err().unwrap().kind, Kind::Cut);
        assert!(read_event(&answer("STOP"), "").unwrap().finished);
        assert!(read_event(&answer("MAX_TOKENS"), "").unwrap().note.is_some());
        assert!(!read_event("{}", "").unwrap().finished);
    }

    #[test]
    fn thinking_notes_are_not_part_of_the_answer() {
        let data = json!({"candidates": [{"content": {"parts": [{"text": "hm", "thought": true}, {"text": "42"}]}}]});
        assert_eq!(read_event(&data.to_string(), "").unwrap().text, "42");
    }

    #[test]
    fn errors_are_specific_and_never_contain_the_key() {
        let bad = json!({"error": {"message": "API key not valid. Please pass a valid API key."}}).to_string();
        assert_eq!(explain(400, bad.as_bytes(), "k").kind, Kind::Key);
        let echo = json!({"error": {"message": "Bad value SECRET-1 in request"}}).to_string();
        let said = explain(400, echo.as_bytes(), "SECRET-1").text;
        assert!(said.contains("Bad value") && !said.contains("SECRET-1"), "{said}");
        assert_eq!(explain(404, b"<html>", "k").kind, Kind::Model);
        assert!(explain(429, b"", "k").text.contains("limit"));
        assert!(explain(503, b"", "k").text.contains("overloaded"));
    }

    #[test]
    fn the_request_carries_history_images_and_safety() {
        let question = Question {
            system: "Be brief".into(),
            before: vec![("a".into(), "b".into())],
            text: "c".into(),
            images: vec![Image { mime: "image/png", data: "AAAA".into() }],
            threshold: "BLOCK_NONE".into(),
            ..Question::default()
        };
        let body = question.body();
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["contents"][2]["parts"][0]["inlineData"]["mimeType"], "image/png");
        assert_eq!(body["contents"][2]["parts"][1]["text"], "c");
        assert_eq!(body["safetySettings"][3]["threshold"], "BLOCK_NONE");
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Be brief");
        assert_eq!(Question::default().body()["safetySettings"][0]["threshold"], "BLOCK_ONLY_HIGH");
        assert!(Question::default().body().get("systemInstruction").is_none());
    }

    #[test]
    fn retired_and_malformed_models_are_replaced() {
        assert_eq!(current_model("gemini-2.5-pro"), "gemini-3.8-flash");
        assert_eq!(current_model("gemini-4-neon"), "gemini-4-neon");
        assert_eq!(current_model("../x?key=1"), DEFAULT_MODEL);
        assert_eq!(current_model(""), DEFAULT_MODEL);
        for (_, new) in REPLACED {
            assert_eq!(current_model(new), *new, "a replacement must itself be current");
        }
        let models = json!([
            {"name": "models/gemini-3.8-flash", "displayName": "Flash", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-2.5-pro", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]},
        ]);
        assert_eq!(usable(&models), [("gemini-3.8-flash".to_owned(), "Flash".to_owned())]);
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let text = "![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1]; println![];\n```\n![z](u)";
        let shown = answer_markdown(text);
        assert!(shown.starts_with("!\\[x]"), "{shown}");
        assert!(shown.contains("`![y]`") && shown.contains("vec![1]; println![];"), "{shown}");
        assert!(shown.ends_with("!\\[z](u)"), "{shown}");
    }
}
