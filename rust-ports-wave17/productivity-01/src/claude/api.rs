//! The Claude API: which models there are, how much of a conversation fits, and the answer.
use crate::{
    kit,
    stream::{self, Call, Outcome},
    task::{Fault, Run},
};
use serde_json::{json, Value};
use std::sync::Arc;
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const API: &str = "https://api.anthropic.com/v1";
/// With this version the older models still accept a temperature.
const VERSION: &str = "2023-06-01";
const CACHE: &str = "available-models";
const DAY: i64 = 24 * 60 * 60 * 1000;
/// An answer that comes in one piece must not keep the connection silent for too long.
const MOST_AT_ONCE: u64 = 21_000;
const MANY: u64 = 200_000;

/// A model as the service lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The most tokens it reads, and the most it writes.
    pub reads: u64,
    pub writes: u64,
}

/// For the time before the list could be loaded.
fn fallback() -> Vec<Model> {
    [("claude-opus-5-6", "Claude Opus 5.6"), ("claude-sonnet-5-6", "Claude Sonnet 5.6"), ("claude-haiku-5-5", "Claude Haiku 5.5")]
        .map(|(id, name)| Model { id: id.into(), name: name.into(), reads: 1_000_000, writes: 128_000 })
        .into()
}

fn read_model(raw: &Value) -> Option<Model> {
    let id = raw["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 200)?;
    let name = ui::clean_line(ui::text(raw, "display_name"), 200);
    let count = |name: &str, default: u64| raw[name].as_u64().filter(|n| *n > 0).unwrap_or(default);
    Some(Model { id: id.into(), name: if name.is_empty() { id.into() } else { name }, reads: count("max_input_tokens", MANY), writes: count("max_tokens", 4096) })
}

fn headers(key: &str) -> [(&'static str, String); 2] {
    [("x-api-key", key.to_owned()), ("anthropic-version", VERSION.to_owned())]
}

fn signed(mut request: Request, key: &str) -> Request {
    for (name, value) in headers(key) {
        request = request.header(name, value);
    }
    request
}

/// The models of this account, the newest first. The list is kept for a day. When it cannot be
/// loaded, the second value says why, and the last known list is used.
pub async fn models(ctx: &ExtensionContext, key: &str, fresh: bool) -> (Vec<Model>, Option<Fault>) {
    let store = sdk::read_store(ctx, CACHE).await.unwrap_or_default();
    let known: Vec<Model> = kit::list(&store["items"]).iter().filter_map(read_model).collect();
    let age = kit::now().saturating_sub(store["at"].as_i64().unwrap_or(0));
    if !fresh && !known.is_empty() && (0..DAY).contains(&age) {
        return (known, None);
    }
    match load(key).await {
        Ok(raw) => {
            let found: Vec<Model> = raw.iter().filter_map(read_model).collect();
            // Without the cache the list is only loaded again.
            let _ = sdk::update_store(ctx, CACHE, move |store| {
                *store = json!({"at": kit::now(), "items": raw});
                Ok(())
            })
            .await;
            (found, None)
        }
        Err(fault) => (if known.is_empty() { fallback() } else { known }, Some(fault)),
    }
}

async fn load(key: &str) -> Result<Vec<Value>, Fault> {
    let (mut all, mut after) = (vec![], String::new());
    for _ in 0..10 {
        let next = if after.is_empty() { String::new() } else { format!("&after_id={}", sdk::encode_component(&after)) };
        let reply = signed(Request::get(format!("{API}/models?limit=1000{next}")), key).send().await?;
        let body = reply.json().unwrap_or_default();
        if let Some(fault) = refusal(reply.status, &body, key) {
            return Err(fault);
        }
        all.extend(kit::list(&body["data"]).iter().filter(|m| read_model(m).is_some()).cloned());
        after = ui::text(&body, "last_id").to_owned();
        if body["has_more"] != true || after.is_empty() {
            break;
        }
    }
    if all.is_empty() { Err("Claude sent a list of models Tezbar could not read.".into()) } else { Ok(all) }
}

/// Explains a refusal. A stream reports some after it began.
fn refusal(status: u16, body: &Value, key: &str) -> Option<Fault> {
    if (200..300).contains(&status) && body["type"] != "error" {
        return None;
    }
    let said = kit::said(body, key);
    Some(match (status, ui::text(&body["error"], "type")) {
        (401, _) | (_, "authentication_error") => Fault::key("Claude rejected the API key. Check it in the extension settings."),
        (403, _) => Fault::key(format!("This API key may not do that. {said}").trim().to_owned()),
        (429, _) | (_, "rate_limit_error") => "You have reached the rate limit of your Claude account. Wait a moment and try again.".into(),
        (529, _) | (_, "overloaded_error") => "Claude is overloaded. Try again in a moment.".into(),
        (413, _) => "This question is too long for Claude.".into(),
        (404, _) => format!("Claude does not know this model. Choose another one in Models. {said}").trim().into(),
        (500..=599, _) | (_, "api_error") => "Claude is having problems. Try again later.".into(),
        _ if said.is_empty() => format!("Claude refused the request (HTTP {status}).").into(),
        _ => format!("Claude refused the request: {said}").into(),
    })
}

// ---- One answer

/// Everything one answer needs.
pub struct Question {
    pub key: String,
    /// The user's model: `option`, `prompt`, `temperature`, `max_tokens`.
    pub model: Value,
    /// Earlier turns: what was asked, what was answered.
    pub before: Vec<(String, String)>,
    pub text: String,
    pub stream: bool,
}

/// `claude-opus-4-7` is (4, 7), `claude-3-5-haiku-20241022` is (3, 5). A date is no version.
fn generation(id: &str) -> (u32, u32) {
    let mut numbers = id.split('-').filter(|part| part.len() <= 2).filter_map(|part| part.parse::<u32>().ok());
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0))
}

/// Models from 4.7 on choose their own temperature and refuse a request that names one.
pub fn takes_temperature(id: &str) -> bool {
    (1..=4).contains(&generation(id).0) && generation(id) < (4, 7)
}

/// The model Anthropic names in place of one it has retired. An account no longer lists those, but a
/// model the user saved may still name one.
/// Source: https://platform.claude.com/docs/en/about-claude/model-deprecations
fn successor(id: &str) -> &str {
    let dated = id.rsplit_once('-').filter(|(_, date)| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()));
    match dated.map_or(id, |(name, _)| name) {
        "claude-opus-4-5" => "claude-opus-5-6",
        "claude-sonnet-4-5" => "claude-sonnet-5-6",
        "claude-opus-4-1" | "claude-opus-4" | "claude-3-opus" => "claude-opus-4-8",
        "claude-sonnet-4" | "claude-3-7-sonnet" | "claude-3-5-sonnet" | "claude-3-sonnet" => "claude-sonnet-5-5",
        "claude-3-5-haiku" | "claude-3-haiku" => "claude-haiku-4-5-20251001",
        _ => id,
    }
}

fn body(question: &Question, model: &Model, skip: usize) -> Value {
    let mut messages = vec![];
    for (asked, answered) in question.before.iter().skip(skip) {
        messages.push(json!({"role": "user", "content": asked}));
        messages.push(json!({"role": "assistant", "content": answered}));
    }
    messages.push(json!({"role": "user", "content": question.text}));
    let mut body = json!({"model": model.id, "messages": messages});
    let system = ui::text(&question.model, "prompt").trim();
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    body
}

fn size(question: &Question, skip: usize) -> usize {
    let turns: usize = question.before.iter().skip(skip).map(|(a, b)| a.len() + b.len()).sum();
    turns + question.text.len() + ui::text(&question.model, "prompt").len()
}

/// How many of the oldest turns have to stay out so that the rest fits. Claude counts the tokens,
/// but only for a conversation that could be too long: a token has at least one byte.
async fn too_many(question: &Question, model: &Model) -> usize {
    let limit = usize::try_from(model.reads).unwrap_or(usize::MAX);
    if size(question, 0) <= limit {
        return 0;
    }
    let (mut low, mut high) = (0, question.before.len());
    while low < high {
        let middle = (low + high) / 2;
        let fits = match count(question, model, middle).await {
            Some(tokens) => tokens <= model.reads,
            // Most texts have more than two bytes for each token.
            None => size(question, middle) / 2 <= limit,
        };
        if fits {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

async fn count(question: &Question, model: &Model, skip: usize) -> Option<u64> {
    let request = signed(Request::post(format!("{API}/messages/count_tokens"), body(question, model, skip)), &question.key);
    request.json().await.ok()?["input_tokens"].as_u64()
}

/// What the end of an answer means for the reader.
fn ending(reason: &str, details: &Value, any: bool) -> Result<String, Fault> {
    let why = ui::clean_line(ui::text(details, "explanation"), 300);
    let text = match reason {
        "refusal" => format!("Claude declined to answer this. {why}").trim().to_owned(),
        "max_tokens" if any => "The answer reached the token limit of this model, so it is cut off. Allow more in Models.".into(),
        "max_tokens" => "Claude used all allowed tokens before it began to answer. Allow more in Models.".into(),
        "model_context_window_exceeded" => "The conversation is as long as this model can handle. Start a new one.".into(),
        _ if any => return Ok(String::new()),
        _ => "Claude returned an empty answer. Try again.".into(),
    };
    if any { Ok(text) } else { Err(text.into()) }
}

/// Takes in one event. Returns whether it was the last one.
fn take(event: &Value, key: &str, end: &mut (String, Value), mut add: impl FnMut(&str) -> Result<(), Fault>) -> Result<bool, Fault> {
    match ui::text(event, "type") {
        "error" => return Err(refusal(200, event, key).unwrap_or_else(|| "Claude stopped with an error.".into())),
        "content_block_delta" if event["delta"]["type"] == "text_delta" => add(ui::text(&event["delta"], "text"))?,
        "message_delta" => {
            if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                *end = (reason.to_owned(), event["delta"]["stop_details"].clone());
            }
        }
        "message_stop" => return Ok(true),
        _ => {}
    }
    Ok(false)
}

pub async fn answer(ctx: ExtensionContext, run: Arc<Run>, question: Question) -> Result<(), Fault> {
    let (available, trouble) = models(&ctx, &question.key, false).await;
    if let Some(fault) = trouble.filter(|f| f.key) {
        return Err(fault);
    }
    let wanted = ui::text(&question.model, "option");
    let find = |id: &str| available.iter().find(|m| m.id == id);
    let listed = if wanted.is_empty() { available.first() } else { find(wanted).or_else(|| find(successor(wanted))) };
    // A model that is not in the list may still answer; the service decides.
    let model = listed.cloned().unwrap_or_else(|| {
        let id = successor(wanted);
        Model { id: id.into(), name: id.into(), reads: MANY, writes: 4096 }
    });
    run.add("model", model.name.as_str());
    let skip = too_many(&question, &model).await;
    let mut body = body(&question, &model, skip);
    let tokens = kit::number(&question.model["max_tokens"]).filter(|n| (1.0..1e9).contains(n)).map_or(4096, |n| n as u64).min(model.writes);
    body["max_tokens"] = json!(if question.stream { tokens } else { tokens.min(MOST_AT_ONCE) });
    body["stream"] = json!(question.stream);
    if let Some(temperature) = kit::number(&question.model["temperature"]).filter(|_| takes_temperature(&model.id)) {
        body["temperature"] = json!(temperature.clamp(0.0, 1.0));
    }
    let headers = headers(&question.key);
    let url = format!("{API}/messages");
    let call = Call { service: "Claude", url: &url, headers: &headers, body: &body, allow_http: false };
    let mut end = (String::new(), Value::Null);
    match stream::post(&ctx, call, |event| take(event, &question.key, &mut end, |text| run.append(text))).await? {
        Outcome::Streamed(true) => {}
        Outcome::Streamed(false) => return Err("The connection ended before the answer was complete.".into()),
        Outcome::Whole(status, reply) => {
            if let Some(fault) = refusal(status, &reply, &question.key) {
                return Err(fault);
            }
            let blocks = reply["content"].as_array().ok_or("Claude sent an answer Tezbar could not read.")?;
            for block in blocks.iter().filter(|b| b["type"] == "text") {
                run.append(ui::text(block, "text"))?;
            }
            end = (ui::text(&reply, "stop_reason").to_owned(), reply["stop_details"].clone());
        }
    }
    let note = ending(&end.0, &end.1, !run.snapshot().text.trim().is_empty())?;
    let left_out = match skip {
        0 => String::new(),
        n => format!("The conversation is too long for this model: the oldest {} left out.", if n == 1 { "question was".into() } else { format!("{n} questions were") }),
    };
    run.add("note", [note, left_out].join(" ").trim());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_older_models_get_a_temperature() {
        for id in ["claude-opus-4-1-20250805", "claude-haiku-4-5", "claude-sonnet-4-6", "claude-3-5-haiku-20241022", "claude-3-opus-20240229", "claude-sonnet-4-20250514"] {
            assert!(takes_temperature(id), "{id}");
        }
        for id in ["claude-opus-4-7", "claude-opus-5", "claude-sonnet-5-6", "claude-fable-5-2", "claude-next", ""] {
            assert!(!takes_temperature(id), "{id}");
        }
    }

    #[test]
    fn only_retired_models_have_a_successor() {
        assert_eq!(successor("claude-sonnet-4-5-20250929"), "claude-sonnet-5-6");
        assert_eq!((successor("claude-opus-4-20250514"), successor("claude-opus-4-1")), ("claude-opus-4-8", "claude-opus-4-8"));
        for id in ["claude-opus-4-6", "claude-sonnet-4-6", "claude-haiku-4-5-20251001", "claude-next", ""] {
            assert_eq!(successor(id), id);
        }
    }

    #[test]
    fn refusals_are_specific_and_never_contain_the_key() {
        let of = |status: u16, kind: &str, said: &str| refusal(status, &json!({"type": "error", "error": {"type": kind, "message": said}}), "sk-1").unwrap();
        assert_eq!(refusal(200, &json!({"type": "message"}), "sk-1"), None);
        assert!(of(401, "authentication_error", "x").key && of(200, "authentication_error", "").key);
        assert!(of(429, "rate_limit_error", "").text.contains("rate limit"));
        assert!(of(529, "overloaded_error", "").text.contains("overloaded"));
        assert!(of(200, "overloaded_error", "").text.contains("overloaded"));
        assert!(of(404, "not_found_error", "model: x").text.ends_with("model: x"));
        assert_eq!(of(400, "invalid_request_error", "Bad sk-1 value").text, "Claude refused the request: Bad [hidden] value");
        assert!(refusal(502, &Value::Null, "").unwrap().text.contains("problems"));
    }

    #[test]
    fn events_become_text_and_an_ending() {
        let (mut text, mut end) = (String::new(), (String::new(), Value::Null));
        let mut feed = |event: Value| take(&event, "k", &mut end, |t| { text.push_str(t); Ok(()) });
        assert_eq!(feed(json!({"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "hm"}})), Ok(false));
        assert_eq!(feed(json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Привет"}})), Ok(false));
        assert_eq!(feed(json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}})), Ok(false));
        assert_eq!(feed(json!({"type": "message_stop"})), Ok(true));
        assert!(feed(json!({"type": "error", "error": {"type": "overloaded_error"}})).is_err());
        assert_eq!((text.as_str(), end.0.as_str()), ("Привет", "max_tokens"));
        assert_eq!(ending("end_turn", &Value::Null, true), Ok(String::new()));
        assert!(ending("end_turn", &Value::Null, false).unwrap_err().text.contains("empty"));
        assert!(ending("max_tokens", &Value::Null, true).unwrap().contains("cut off"));
        assert!(ending("refusal", &json!({"explanation": "Because."}), false).unwrap_err().text.ends_with("Because."));
    }

    #[test]
    fn requests_leave_out_the_oldest_turns() {
        let question = Question {
            key: "k".into(),
            model: json!({"prompt": " Be kind "}),
            before: vec![("a".into(), "1".into()), ("b".into(), "2".into())],
            text: "c".into(),
            stream: true,
        };
        let model = &fallback()[0];
        let all = body(&question, model, 0);
        assert_eq!((all["system"].as_str(), kit::list(&all["messages"]).len()), (Some("Be kind"), 5));
        let less = body(&question, model, 1);
        assert_eq!((&less["messages"][0]["content"], kit::list(&less["messages"]).len()), (&json!("b"), 3));
        assert_eq!((size(&question, 0), size(&question, 2)), (14, 10));
    }

    #[test]
    fn listed_models_are_read_with_care() {
        let model = read_model(&json!({"id": "m", "display_name": "M", "max_input_tokens": 5, "max_tokens": 6})).unwrap();
        assert_eq!((model.name.as_str(), model.reads, model.writes), ("M", 5, 6));
        assert_eq!(read_model(&json!({"id": "m"})).map(|m| (m.name, m.writes)), Some(("m".into(), 4096)));
        assert!(read_model(&json!({"id": 3})).is_none() && read_model(&json!("x")).is_none());
    }
}
