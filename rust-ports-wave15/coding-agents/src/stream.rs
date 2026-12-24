//! Streamed answers in the OpenAI and Anthropic chat formats.
//!
//! The shared web client cannot stream, so this has a client of its own. Keys travel only in
//! headers, and nothing here puts one, or a raw response body, into an error.
use crate::kit;
use reqwest::header::HeaderValue;
use serde_json::Value;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::sync::Notify;

const MAX_ANSWER: usize = 400_000;
const MAX_EVENT: usize = 4 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

/// One request for an answer.
pub struct Ask {
    /// Used in messages.
    pub service: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Value,
    /// Anthropic's format instead of OpenAI's.
    pub claude: bool,
    pub secret: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Working,
    Done,
    Stopped,
    Failed(String),
}

#[derive(Clone)]
pub struct Snapshot {
    pub text: String,
    pub phase: Phase,
    pub note: Option<String>,
}

/// One answer while it arrives. The view reads it, the background task writes it.
pub struct Run {
    /// The message this answers; empty for a single question.
    pub id: String,
    now: Mutex<Snapshot>,
    stop: Notify,
}

impl Run {
    pub fn snapshot(&self) -> Snapshot {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn working(&self) -> bool {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).phase == Phase::Working
    }

    fn set(&self, change: impl FnOnce(&mut Snapshot)) {
        change(&mut self.now.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Stops the answer and waits a moment until what arrived is saved.
    pub async fn finish(&self) {
        if self.working() {
            self.stop.notify_one();
        }
        for _ in 0..100 {
            if !self.working() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// The current answer of every open session.
pub fn runs() -> MutexGuard<'static, HashMap<String, Arc<Run>>> {
    static RUNS: OnceLock<Mutex<HashMap<String, Arc<Run>>>> = OnceLock::new();
    RUNS.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

pub fn current(payload: &Value) -> Option<Arc<Run>> {
    runs().get(ui::text(payload, "sessionId")).cloned()
}

/// The session ended.
pub async fn close(payload: &Value) {
    let run = runs().remove(ui::text(payload, "sessionId"));
    if let Some(run) = run {
        run.finish().await;
    }
}

/// Starts an answer for the session of `payload`. `save` stores the outcome and may return a
/// problem to show; the view shows the end only afterwards.
pub fn start<P, F, S>(ctx: &ExtensionContext, payload: &Value, id: &str, prepare: P, save: S) -> Result<(), String>
where
    P: Future<Output = Result<Ask, String>> + Send + 'static,
    S: FnOnce(ExtensionContext, Snapshot) -> F + Send + 'static,
    F: Future<Output = Option<String>> + Send + 'static,
{
    let run = Arc::new(Run {
        id: id.to_owned(),
        now: Mutex::new(Snapshot { text: String::new(), phase: Phase::Working, note: None }),
        stop: Notify::new(),
    });
    let (own, session) = (run.clone(), ctx.clone());
    ctx.spawn(async move {
        let work = async {
            let ask = prepare.await?;
            stream(&session, &own, &ask).await
        };
        let phase = tokio::select! {
            biased;
            _ = own.stop.notified() => Phase::Stopped,
            result = work => result.map_or_else(Phase::Failed, |()| Phase::Done),
        };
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
    runs().insert(ui::text(payload, "sessionId").to_owned(), run);
    Ok(())
}

/// What a service says about an error, in one of the usual shapes.
pub fn said(body: &Value) -> &str {
    let places = [&body["error"]["message"], &body["error"], &body["message"], &body["detail"]];
    places.into_iter().find_map(Value::as_str).unwrap_or_default().trim()
}

pub fn explain(service: &str, status: u16, body: &[u8], secret: &str) -> String {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    let reason = ui::clean_line(said(&body), 300);
    let reason = if secret.is_empty() { reason } else { reason.replace(secret, "[key]") };
    match status {
        401 => format!("{service} rejected the key. Check it in the extension settings."),
        429 => format!("{service} is rate limiting requests. Try again in a moment."),
        404 if reason.is_empty() => format!("{service} does not know this model or address."),
        500..=599 if reason.is_empty() => format!("{service} is having problems (HTTP {status}). Try again later."),
        _ if reason.is_empty() => format!("{service} refused the request (HTTP {status})."),
        _ => format!("{service} answered: {reason}"),
    }
}

/// What one streamed event adds.
#[derive(Default)]
struct Progress {
    text: String,
    finished: bool,
    note: Option<String>,
}

fn read_event(data: &str, ask: &Ask) -> Result<Progress, String> {
    let mut progress = Progress::default();
    if data.trim() == "[DONE]" {
        progress.finished = true;
        return Ok(progress);
    }
    let event: Value = serde_json::from_str(data).map_err(|_| format!("{} sent an answer Tezbar could not read.", ask.service))?;
    if event["error"].is_object() || event["error"].is_string() {
        return Err(explain(ask.service, 400, data.as_bytes(), &ask.secret));
    }
    let reason = if ask.claude {
        if event["delta"]["type"] == "text_delta" {
            progress.text.push_str(ui::text(&event["delta"], "text"));
        }
        progress.finished = event["type"] == "message_stop";
        event["delta"]["stop_reason"].as_str()
    } else {
        let choice = &event["choices"][0];
        progress.text.push_str(ui::text(&choice["delta"], "content"));
        // A server without streaming answers with the whole message.
        progress.text.push_str(ui::text(&choice["message"], "content"));
        choice["finish_reason"].as_str()
    };
    if let Some(reason) = reason {
        progress.finished = true;
        progress.note = match reason {
            "length" | "max_tokens" => Some("The answer reached the model's length limit.".into()),
            "content_filter" | "refusal" => Some("The model declined to continue.".into()),
            _ => None,
        };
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
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut out = vec![];
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            out.extend(self.line(&line));
        }
        out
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
    /// dropped: the missing finish reason reports the cut.
    fn rest(&mut self) -> Option<String> {
        let line = std::mem::take(&mut self.buffer);
        self.line(&line);
        let data = std::mem::take(&mut self.data);
        (data.trim() == "[DONE]" || serde_json::from_str::<Value>(&data).is_ok()).then_some(data)
    }
}

async fn stream(ctx: &ExtensionContext, run: &Run, ask: &Ask) -> Result<(), String> {
    let mut response = send(ask).await?;
    let status = response.status().as_u16();
    let kind = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    if !(200..300).contains(&status) || kind.contains("application/json") {
        let mut body = vec![];
        while let Ok(Some(chunk)) = response.chunk().await {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_EVENT {
                return Err(format!("{} sent more than Tezbar accepts at once.", ask.service));
            }
        }
        if !(200..300).contains(&status) {
            return Err(explain(ask.service, status, &body, &ask.secret));
        }
        let whole = read_event(&String::from_utf8_lossy(&body), ask)?;
        run.set(|now| (now.text, now.note) = (kit::clip(&whole.text, MAX_ANSWER), whole.note));
        return filled(run, ask);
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
            Ok(Some(bytes)) => (events.push(&bytes), false),
            Ok(None) | Err(_) => (events.rest().into_iter().collect(), true),
        };
        if events.buffer.len() + events.data.len() > MAX_EVENT {
            return Err(format!("{} sent more than Tezbar accepts at once.", ask.service));
        }
        for data in ready {
            let progress = read_event(&data, ask)?;
            finished |= progress.finished;
            dirty |= !progress.text.is_empty();
            let mut full = false;
            run.set(|now| {
                now.text.push_str(&progress.text);
                now.note = progress.note.or(now.note.take());
                full = now.text.len() > MAX_ANSWER;
            });
            if full {
                return Err("The answer is longer than Tezbar shows. Ask for a shorter one.".into());
            }
        }
        if ended {
            break;
        }
    }
    if !finished {
        return Err("The connection ended before the answer was complete.".into());
    }
    filled(run, ask)
}

fn filled(run: &Run, ask: &Ask) -> Result<(), String> {
    match run.snapshot().text.trim().is_empty() {
        true => Err(format!("{} returned an empty answer. Try again or rephrase.", ask.service)),
        false => Ok(()),
    }
}

async fn send(ask: &Ask) -> Result<reqwest::Response, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            // An agent can work for minutes before its first word; Stop is always there.
            .read_timeout(Duration::from_secs(600))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    let client = client.as_ref().ok_or("Could not start the HTTP client.")?;
    let mut request = client.post(address(&ask.url)).json(&ask.body);
    for (name, value) in &ask.headers {
        let mut value = HeaderValue::from_str(value)
            .map_err(|_| "The key contains characters a key cannot have. Check it in the extension settings.")?;
        value.set_sensitive(true);
        request = request.header(*name, value);
    }
    request.send().await.map_err(|error| match error.is_timeout() {
        true => format!("{} took too long to answer. Try again.", ask.service),
        false => format!("Could not reach {}. Check your connection and the extension settings.", ask.service),
    })
}

/// Tests only: the same rerouting as `web::Request`, which drops the port too.
#[cfg(feature = "fixture-network")]
fn address(url: &str) -> String {
    match (std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN"), url::Url::parse(url)) {
        (Ok(origin), Ok(real)) if origin.starts_with("http://127.0.0.1:") => {
            format!("{origin}/{}{}", real.host_str().unwrap_or_default(), real.path())
        }
        _ => url.to_owned(),
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: &str) -> &str {
    url
}

/// The line below an answer that did not end normally.
pub fn footnote(phase: &Phase, note: Option<&str>) -> String {
    let text = match phase {
        Phase::Stopped => "Stopped.",
        Phase::Failed(reason) => reason,
        Phase::Working | Phase::Done => note.unwrap_or_default(),
    };
    if text.is_empty() { String::new() } else { format!("\n\n---\n\n*{}*", ui::escape_markdown(text)) }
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
    use serde_json::json;

    fn ask(claude: bool) -> Ask {
        Ask { service: "Test", url: String::new(), headers: vec![], body: Value::Null, claude, secret: "SECRET-1".into() }
    }

    #[test]
    fn events_survive_any_chunk_border() {
        let event = |text: &str| json!({"choices": [{"delta": {"content": text}}]}).to_string();
        let wire = format!("data: {}\r\n\r\n: note\r\ndata: {}\n\ndata: [DONE]", event("Привет "), event("👋"));
        for size in 1..12 {
            let (mut events, mut text) = (Events::default(), String::new());
            for chunk in wire.as_bytes().chunks(size) {
                for data in events.push(chunk) {
                    text += &read_event(&data, &ask(false)).unwrap().text;
                }
            }
            assert_eq!(text, "Привет 👋", "chunk size {size}");
            assert!(read_event(&events.rest().unwrap(), &ask(false)).unwrap().finished);
        }
        let mut events = Events::default();
        events.push(b"data: {\"choices\": [{\"del");
        assert!(events.rest().is_none());
    }

    #[test]
    fn both_formats_are_read() {
        let claude = |value: Value| read_event(&value.to_string(), &ask(true)).unwrap();
        assert_eq!(claude(json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "a"}})).text, "a");
        assert_eq!(claude(json!({"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "a"}})).text, "");
        assert!(claude(json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}})).note.is_some());
        assert!(claude(json!({"type": "message_stop"})).finished);
        assert!(!claude(json!({"type": "ping"})).finished);
        let whole = json!({"choices": [{"message": {"content": "x"}, "finish_reason": "stop"}]}).to_string();
        let whole = read_event(&whole, &ask(false)).unwrap();
        assert!(whole.text == "x" && whole.finished && whole.note.is_none());
        assert!(read_event("<html>", &ask(false)).is_err());
    }

    #[test]
    fn errors_are_specific_and_never_contain_the_key() {
        let echo = json!({"error": {"message": "Bad value SECRET-1 in request"}}).to_string();
        let shown = read_event(&echo, &ask(false)).err().unwrap();
        assert!(shown.contains("Bad value") && !shown.contains("SECRET-1"), "{shown}");
        assert!(explain("Test", 401, echo.as_bytes(), "").contains("rejected the key"));
        assert!(explain("Test", 502, b"<html>", "").contains("HTTP 502"));
        assert_eq!(said(&json!({"detail": "x"})), "x");
        assert_eq!(said(&Value::Null), "");
    }

    #[test]
    fn remote_images_are_text_but_code_is_untouched() {
        let shown = answer_markdown("![x](https://a.b/c)\n`![y]` ok\n```rust\nvec![1];\n```\n![z](u)");
        assert!(shown.starts_with("!\\[x]") && shown.contains("`![y]`"), "{shown}");
        assert!(shown.contains("vec![1];") && shown.ends_with("!\\[z](u)"), "{shown}");
    }
}
