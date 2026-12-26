//! One question to OpenAI whose answer arrives piece by piece as server-sent events.
//! `web::Request` of the shared kit reads an answer only as a whole. The reading of the stream is
//! from the accepted lane `productivity-13`.
use super::task::Run;
use crate::kit::{self, Fault};
use reqwest::header::HeaderValue;
use serde_json::{json, Value};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use url::Url;

const URL: &str = "https://api.openai.com/v1/chat/completions";
const KEYS: &str = "https://platform.openai.com/api-keys";
const BILLING: &str = "https://platform.openai.com/settings/organization/billing/overview";
const MAX_BODY: usize = 8 * 1024 * 1024;
const REDRAW: Duration = Duration::from_millis(220);

/// The offered models, the default first. All of them understand pictures. The number says
/// whether a model can answer without thinking first; only then it accepts a temperature.
const MODELS: [(&str, bool); 3] = [("gpt-6-luna", true), ("gpt-6.1-terra", true), ("gpt-6.2-sol", false)];

/// The body of a request without its messages, from the settings.
fn options(payload: &Value) -> Result<Value, Fault> {
    let wrong = |message: &str| Fault::setup("Setting Not Valid", message);
    let (model, calm) = match kit::setting(payload, "model") {
        None => MODELS[0],
        Some(name) => MODELS.into_iter().find(|(id, _)| *id == name).ok_or_else(|| wrong("The chosen model is no longer offered. Choose another one in the extension settings."))?,
    };
    let length = kit::setting(payload, "maxTokens").unwrap_or("1000").parse::<u32>().ok().filter(|n| (1..=100_000).contains(n));
    let length = length.ok_or_else(|| wrong("Max Tokens must be a whole number from 1 to 100000."))?;
    let warmth = kit::setting(payload, "temperature").unwrap_or("0.7").replace(',', ".").parse::<f64>().ok().filter(|n| (0.0..=2.0).contains(n));
    let warmth = warmth.ok_or_else(|| wrong("The temperature must be a number from 0 to 2."))?;
    let mut body = json!({"model": model, "max_completion_tokens": length, "stream": true, "reasoning_effort": if calm { "none" } else { "low" }});
    if calm {
        body["temperature"] = json!(warmth);
    }
    Ok(body)
}

/// What a refusal means. The words of the service are shown only where they help: those about a
/// wrong key contain a part of the key.
fn refusal(status: u16, answer: &Value) -> Fault {
    let error = &answer["error"];
    let said = ui::clean_line(kit::text(error, "message"), 400);
    match (status, kit::text(error, "code")) {
        (401, _) => Fault::setup("API Key Not Accepted", "OpenAI did not accept the API key. Check it in the extension settings.").link("Open API Keys", KEYS),
        (429, "insufficient_quota") => Fault::titled("No Credit Left", "Your OpenAI account has no credit left, or its limit is reached.").link("Open Billing", BILLING),
        (_, "model_not_found") => Fault::setup("Model Not Available", "Your OpenAI account cannot use this model. Choose another one in the extension settings."),
        (400 | 403, _) if !said.is_empty() => Fault::titled("Request Refused", format!("OpenAI refused the request: {said}")),
        _ => kit::refused(status, "OpenAI"),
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

/// Adds the text of an event to the answer. Whether the answer ended with it.
fn take(run: &Run, event: &Value) -> Result<bool, Fault> {
    if event["error"].is_object() {
        return Err(Fault::titled("Service Trouble", format!("OpenAI stopped the answer: {}", ui::clean_line(kit::text(&event["error"], "message"), 400))));
    }
    let choice = &event["choices"][0];
    let text = choice["delta"]["content"].as_str().or_else(|| choice["message"]["content"].as_str());
    run.append(&ui::bounded(text.unwrap_or_default(), usize::MAX))?;
    match choice["finish_reason"].as_str() {
        None => Ok(false),
        Some("length") if run.snapshot().text.is_empty() => Err(Fault::setup("No Room for an Answer", "The model used all of its tokens to think. Raise Max Tokens in the extension settings.")),
        Some("length") => run.append("\n\n*The answer ends here because Max Tokens is reached. You can raise it in the settings.*").map(|()| true),
        Some("content_filter") => Err(Fault::titled("Answer Withheld", "The content filter of OpenAI stopped the answer.")),
        Some(_) => Ok(true),
    }
}

/// Sends the messages and gives the answer to `run` as it arrives.
pub async fn ask(ctx: &ExtensionContext, payload: &Value, messages: Value, run: &Run) -> Result<(), Fault> {
    let key = kit::key(payload, "apiKey").ok_or_else(|| Fault::setup("API Key Missing", "Enter your OpenAI API key in the extension settings.").link("Open API Keys", KEYS))?;
    let mut body = options(payload)?;
    body["messages"] = messages;
    let mut response = connect(key, &body).await?;
    let status = response.status().as_u16();
    let kind = response.headers().get("content-type").and_then(|kind| kind.to_str().ok()).unwrap_or_default();
    let too_much = || Fault::from("OpenAI sent more than Tezbar accepts at once.");
    if status != 200 || !kind.contains("event-stream") {
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped while the answer arrived.")? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_BODY {
                return Err(too_much());
            }
        }
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if status != 200 {
            return Err(refusal(status, &answer));
        }
        return if take(run, &answer)? { Ok(()) } else { Err(kit::unreadable("OpenAI")) };
    }
    let (mut lines, mut ended) = (Lines::default(), false);
    let (mut dirty, mut drawn) = (false, None::<Instant>);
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
        // Lines that start with ":" only keep the connection open.
        for data in ready.iter().filter_map(|line| line.trim().strip_prefix("data:")).map(str::trim) {
            if data == "[DONE]" {
                ended = true;
                continue;
            }
            // Half an event at a cut is reported by the missing end.
            let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
            ended |= take(run, &event)?;
            dirty = true;
        }
        if over {
            return match (ended, run.snapshot().text.trim().is_empty()) {
                (true, false) => Ok(()),
                (true, true) => Err(Fault::titled("Empty Answer", "OpenAI sent an empty answer. Try again.")),
                (false, _) => Err(Fault::titled("Connection Lost", "The connection dropped before the answer was complete.")),
            };
        }
    }
}

fn client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let made = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            // A redirect must never carry the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(180))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref()
}

async fn connect(key: &str, body: &Value) -> Result<reqwest::Response, Fault> {
    let url = Url::parse(URL).map_err(|_| "The address of the service is not valid.")?;
    let client = client().ok_or("Could not start the HTTP client.")?;
    let mut key = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Fault::setup("API Key Not Valid", "The API key contains characters a key cannot have."))?;
    key.set_sensitive(true);
    client.post(address(url)).header("authorization", key).json(body).send().await.map_err(|error| {
        let message = if error.is_timeout() { "OpenAI took too long to answer. Try again." } else { "Could not reach OpenAI. Check your connection." };
        Fault::titled("No Connection", message)
    })
}

/// Tests only: the same rerouting as `web::Request`.
#[cfg(feature = "fixture-network")]
fn address(url: Url) -> Url {
    let origin = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN").unwrap_or_default();
    match Url::parse(&origin) {
        Ok(mut routed) if routed.scheme() == "http" && routed.host_str() == Some("127.0.0.1") => {
            routed.set_path(&format!("/{}{}", url.host_str().unwrap_or_default(), url.path()));
            routed
        }
        _ => url,
    }
}

#[cfg(not(feature = "fixture-network"))]
fn address(url: Url) -> Url {
    url
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn settings_become_options() {
        let made = |preferences: Value| options(&json!({"preferences": preferences}));
        let standard = made(json!({})).unwrap();
        assert_eq!((&standard["model"], &standard["temperature"], &standard["max_completion_tokens"], &standard["reasoning_effort"]), (&json!("gpt-6-luna"), &json!(0.7), &json!(1000), &json!("none")));
        assert_eq!(made(json!({"temperature": "0,5"})).unwrap()["temperature"], 0.5);
        let thinking = made(json!({"model": "gpt-6.2-sol", "temperature": "1"})).unwrap();
        assert_eq!((&thinking["reasoning_effort"], &thinking["temperature"]), (&json!("low"), &Value::Null));
        for bad in [json!({"model": "gpt-4-turbo"}), json!({"temperature": "3"}), json!({"temperature": "NaN"}), json!({"maxTokens": "0"}), json!({"maxTokens": "many"})] {
            assert!(made(bad.clone()).is_err_and(|fault| fault.settings), "{bad}");
        }
    }

    #[test]
    fn refusals_never_show_the_key() {
        let answer = |code: &str| json!({"error": {"message": "Incorrect API key provided: sk-abc", "code": code}});
        assert!(!refusal(401, &answer("invalid_api_key")).message.contains("sk-") && refusal(401, &Value::Null).settings);
        assert_eq!(refusal(429, &answer("insufficient_quota")).title, "No Credit Left");
        assert_eq!(refusal(429, &json!("text")).title, "Too Many Requests");
        assert!(refusal(404, &answer("model_not_found")).settings && refusal(400, &json!({"error": {"message": "too long"}})).message.ends_with("too long"));
    }
}
