//! One answer of OpenAI's chat completions, shown while it arrives.
use super::run::Run;
use crate::kit::{text, Fault};
use reqwest::header::HeaderValue;
use serde_json::{json, Value};
use std::{sync::OnceLock, time::{Duration, Instant}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const CHAT: &str = "https://api.openai.com/v1/chat/completions";
const KEYS: &str = "https://platform.openai.com/api-keys";
const MODELS: &str = "https://platform.openai.com/docs/models";
const MAX_BODY: usize = 4 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

pub struct Access {
    key: String,
    model: String,
    /// The user's own instructions, if there are any.
    pub prompt: String,
}

/// OpenAI switched off most GPT-3.5 and GPT-4 models in October 2026 and the first GPT-5 ones in December,
/// and ends GPT-4.1, the default of the original, on January 14, 2027. These are current models of the same class.
/// Source: https://developers.openai.com/api/docs/deprecations
fn current(model: &str) -> &str {
    match model {
        "" | "gpt-5-nano" => "gpt-6-luna",
        "gpt-5-mini" | "o4-mini" => "gpt-6.1-terra",
        "gpt-5" | "o1" | "o3" | "o3-mini" => "gpt-6.2-sol",
        _ if model.starts_with("gpt-4") || model.starts_with("gpt-3.5") => "gpt-6-luna",
        _ => model,
    }
}

fn no_key(title: &str, message: &str) -> Fault {
    Fault::setup(title, message).link("Get OpenAI API Key", KEYS)
}

impl Access {
    pub fn new(preferences: &Value) -> Result<Self, Fault> {
        let key = text(preferences, "openaiApiKey").trim().to_owned();
        if key.is_empty() {
            return Err(no_key("Add an OpenAI API Key", "The summaries are written by OpenAI. Enter your own API key in the extension settings."));
        }
        let model = ui::clean_line(text(preferences, "defaultOpenaiModel"), 100);
        Ok(Self { key, model: current(&model).to_owned(), prompt: text(preferences, "openaiPrompt").to_owned() })
    }

    /// Explains a refusal. Some come with the status 200 inside a stream.
    fn refusal(&self, status: u16, body: &Value) -> Option<Fault> {
        let error = &body["error"];
        if (200..300).contains(&status) && error.is_null() {
            return None;
        }
        let code = text(error, "code");
        let said = ui::clean_line(text(error, "message"), 300).replace(&self.key, "[hidden]");
        Some(match status {
            _ if code == "context_length_exceeded" => Fault::titled("Too Many Messages", "They do not fit into one question to this model. Choose fewer days."),
            _ if code == "insufficient_quota" => Fault::titled("No Credit", "OpenAI says that this account has no credit left. Check its billing page."),
            401 => no_key("Key Not Accepted", "OpenAI did not accept the API key. Check it in the extension settings."),
            _ if status == 404 || code == "model_not_found" => {
                Fault::setup("Unknown Model", format!("OpenAI does not offer the model “{}” to this key. Change “OpenAI Model” in the extension settings.", self.model)).link("Show OpenAI Models", MODELS)
            }
            429 => Fault::titled("Too Many Requests", "OpenAI limits your requests. Wait a minute, then regenerate the summary."),
            500..=599 => Fault::titled("Service Trouble", format!("OpenAI has problems at the moment (HTTP {status}). Try again later.")),
            _ if said.is_empty() => Fault::titled("Request Refused", format!("OpenAI answered with HTTP {status}.")),
            // Parts of the key can be in this text, so it is shown only without them.
            _ if said.contains("sk-") => Fault::titled("Request Refused", "OpenAI refused the request."),
            _ => Fault::titled("Request Refused", format!("OpenAI refused the request: {said}")),
        })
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

/// The new words in an event, and whether it is the last one with words.
fn event(event: &Value, part: &str) -> Result<(String, bool), Fault> {
    let choice = &event["choices"][0];
    let words = [text(&choice[part], "content"), text(&choice[part], "refusal")].concat();
    match choice["finish_reason"].as_str() {
        None | Some("") => Ok((words, false)),
        Some("content_filter") => Err(Fault::titled("Summary Withheld", "OpenAI withheld the answer because of its content rules.")),
        Some("length") => Ok((format!("{words}…"), true)),
        Some(_) => Ok((words, true)),
    }
}

fn ending(ended: bool, any: bool) -> Result<(), Fault> {
    match (ended, any) {
        (false, _) => Err(Fault::titled("Summary Not Complete", "The connection ended before the summary was complete. Regenerate it.")),
        (true, false) => Err(Fault::titled("Empty Summary", "The model returned nothing. Regenerate the summary.")),
        (true, true) => Ok(()),
    }
}

fn too_much() -> Fault {
    Fault::titled("Answer Too Large", "OpenAI sent more than Tezbar accepts at once.")
}

pub async fn stream(ctx: &ExtensionContext, access: &Access, instructions: &str, body: &str, run: &Run) -> Result<(), Fault> {
    let messages = json!([{"role": "system", "content": instructions}, {"role": "user", "content": body}]);
    let mut question = json!({"model": access.model, "messages": messages, "stream": true});
    // These models think before they answer; a summary needs little of it.
    if ["gpt-5", "gpt-6"].iter().any(|family| access.model.starts_with(family)) {
        question["reasoning_effort"] = json!("low");
    }
    let mut response = connect(access, &question).await?;
    let status = response.status().as_u16();
    let streamed = response.headers().get("content-type").and_then(|kind| kind.to_str().ok()).is_some_and(|kind| kind.contains("event-stream"));
    let dropped = || Fault::titled("Summary Not Complete", "The connection dropped while the summary arrived. Regenerate it.");
    if status != 200 || !streamed {
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| dropped())? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err(too_much());
            }
        }
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if let Some(fault) = access.refusal(status, &answer) {
            return Err(fault);
        }
        if !answer["choices"][0]["message"].is_object() {
            return Err(Fault::titled("Unreadable Answer", "OpenAI sent something unexpected. Try again later."));
        }
        let (words, _) = event(&answer, "message")?;
        run.add(&words)?;
        return ending(true, !words.trim().is_empty());
    }
    let mut lines = Lines::default();
    let (mut ended, mut any, mut dirty, mut drawn) = (false, false, false, None::<Instant>);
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
        let (ready, over) = match chunk {
            Ok(Some(bytes)) => (lines.push(&bytes), false),
            Ok(None) | Err(_) => (lines.push(b"\n"), true),
        };
        if lines.0.len() > MAX_BODY {
            return Err(too_much());
        }
        for data in ready.iter().filter_map(|line| line.trim().strip_prefix("data:")).map(str::trim) {
            if data == "[DONE]" {
                ended = true;
                continue;
            }
            // Half an event at a cut is reported by the missing end.
            let Ok(found) = serde_json::from_str::<Value>(data) else { continue };
            if let Some(fault) = access.refusal(200, &found) {
                return Err(fault);
            }
            let (words, last) = event(&found, "delta")?;
            run.add(&words)?;
            any |= !words.trim().is_empty();
            ended |= last;
            dirty = true;
        }
        if over {
            return ending(ended, any);
        }
    }
}

async fn connect(access: &Access, question: &Value) -> Result<reqwest::Response, Fault> {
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
    let mut header = HeaderValue::from_str(&format!("Bearer {}", access.key)).map_err(|_| no_key("Key Not Accepted", "The API key contains characters a key cannot have."))?;
    header.set_sensitive(true);
    client.post(address(CHAT)).header("Authorization", header).json(question).send().await.map_err(|error| {
        let message = if error.is_timeout() { "OpenAI took too long to answer. Try again." } else { "OpenAI could not be reached. Check your connection." };
        Fault::titled("No Answer", message)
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

    fn access() -> Access {
        Access::new(&json!({"openaiApiKey": " k-1 ", "defaultOpenaiModel": "gpt-4.1"})).unwrap()
    }

    #[test]
    fn models_that_ended_are_replaced() {
        assert_eq!((current("gpt-4.1"), current(""), current("gpt-3.5-turbo"), current("gpt-6.2-sol"), current("my-model")), ("gpt-6-luna", "gpt-6-luna", "gpt-6-luna", "gpt-6.2-sol", "my-model"));
        assert_eq!((current("gpt-5"), current("gpt-5-mini"), current("gpt-5-nano"), current("gpt-5.4-mini")), ("gpt-6.2-sol", "gpt-6.1-terra", "gpt-6-luna", "gpt-5.4-mini"));
        assert!(Access::new(&json!({"openaiApiKey": " "})).err().unwrap().settings);
    }

    #[test]
    fn refusals_name_the_way_out() {
        let of = |status, body: Value| access().refusal(status, &body).unwrap();
        assert!(of(401, json!({})).settings);
        assert!(of(404, json!({})).message.contains("gpt-6-luna"));
        assert!(of(400, json!({"error": {"code": "context_length_exceeded"}})).message.contains("fewer days"));
        assert!(of(429, json!({"error": {"code": "insufficient_quota"}})).title.contains("Credit"));
        assert!(of(503, json!(null)).message.contains("503"));
        assert!(of(400, json!({"error": {"message": "bad k-1"}})).message.ends_with("bad [hidden]"));
        assert!(!of(400, json!({"error": {"message": "bad sk-abc***xyz"}})).message.contains("abc"));
        assert!(of(200, json!({"error": {"message": "x"}})).message.contains('x'));
        assert!(access().refusal(200, &json!({})).is_none());
    }

    #[test]
    fn events_and_their_end() {
        let piece = |words: &str, end: Value| json!({"choices": [{"delta": {"content": words}, "finish_reason": end}]});
        assert_eq!(event(&piece("Да", Value::Null), "delta").unwrap(), ("Да".into(), false));
        assert_eq!(event(&piece("x", json!("length")), "delta").unwrap(), ("x…".into(), true));
        assert!(event(&piece("", json!("content_filter")), "delta").is_err());
        assert_eq!(event(&json!([]), "delta").unwrap(), (String::new(), false));
        assert!(ending(true, true).is_ok() && ending(false, true).is_err() && ending(true, false).is_err());
        let mut lines = Lines::default();
        let bytes = "data: Привет\r\ndata: x".as_bytes();
        assert!(lines.push(&bytes[..8]).is_empty());
        assert_eq!(lines.push(&bytes[8..]), ["data: Привет"]);
        assert_eq!(lines.push(b"\n"), ["data: x"]);
    }
}
