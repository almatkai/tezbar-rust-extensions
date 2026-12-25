//! The requests to the xAI API and the reading of its answers.
use super::{chats::Turn, models::Model};
use crate::{
    kit,
    stream::{self, Call, Outcome},
    task::{Fault, Run},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Request};

const CHAT: &str = "https://api.x.ai/v1/chat/completions";
const MODELS: &str = "https://api.x.ai/v1/language-models";

pub struct Question<'a> {
    pub key: &'a str,
    pub model: &'a Model,
    /// Oldest first.
    pub before: &'a [Turn],
    pub text: &'a str,
    pub stream: bool,
}

fn body(question: &Question) -> Value {
    let mut messages = vec![];
    if !question.model.prompt.trim().is_empty() {
        messages.push(json!({"role": "system", "content": question.model.prompt}));
    }
    for turn in question.before {
        messages.push(json!({"role": "user", "content": turn.question}));
        messages.push(json!({"role": "assistant", "content": turn.answer}));
    }
    messages.push(json!({"role": "user", "content": question.text}));
    let mut body = json!({"model": question.model.option, "messages": messages, "stream": question.stream});
    // 1 is what the service uses anyway, and some models take no other value.
    if let Some(temperature) = question.model.temperature.parse::<f64>().ok().filter(|t| (*t - 1.0).abs() > 1e-9) {
        body["temperature"] = json!(temperature);
    }
    body
}

/// What a refusal means for the user.
fn refusal(status: u16, body: &Value, key: &str, model: &str) -> Fault {
    let told = [&body["error"], &body["error"]["message"], &body["message"]].into_iter().find_map(Value::as_str).unwrap_or_default();
    let told = ui::clean_line(&told.replace(key, "[hidden]"), 300);
    let lower = told.to_lowercase();
    match status {
        401 => Fault::key("xAI did not accept the API key. Check it in the extension settings."),
        400 if lower.contains("api key") => Fault::key("xAI did not accept the API key. Check it in the extension settings."),
        402 | 403 => "Your xAI account may not use this model, or it has no credit left. See console.x.ai.".into(),
        429 => "Your xAI account has reached a limit. Wait a moment, or choose another model.".into(),
        500.. => format!("xAI has a problem of its own (error {status}). Try again later.").into(),
        _ if status == 404 || lower.contains("model") => {
            format!("xAI cannot use the model \"{model}\". Choose another one in the menu, or change it with the command Models. {told}").trim_end().to_owned().into()
        }
        _ if told.is_empty() => format!("xAI refused the question (error {status}).").into(),
        _ => format!("xAI said: {told}").into(),
    }
}

/// Asks the question and writes the answer into `run` as it arrives.
pub async fn answer(ctx: &ExtensionContext, run: &Run, question: &Question<'_>) -> Result<(), Fault> {
    let refused = |status, reply: &Value| refusal(status, reply, question.key, &question.model.option);
    let body = body(question);
    let headers = [("authorization", format!("Bearer {}", question.key))];
    let call = Call { service: "xAI", url: CHAT, headers: &headers, body: &body };
    let take = |event: &Value| {
        if !event["error"].is_null() {
            return Err(refused(400, event));
        }
        let choice = &event["choices"][0];
        run.append(ui::text(&choice["delta"], "content"))?;
        Ok(choice["finish_reason"].is_string())
    };
    match stream::post(ctx, call, take).await? {
        Outcome::Whole(200, reply) => run.append(ui::text(&reply["choices"][0]["message"], "content"))?,
        Outcome::Whole(status, reply) => return Err(refused(status, &reply)),
        Outcome::Streamed(true) => {}
        Outcome::Streamed(false) => return Err("The connection dropped before the answer was complete.".into()),
    }
    if run.snapshot().text.trim().is_empty() {
        return Err("xAI sent an empty answer. Try again.".into());
    }
    Ok(())
}

/// The models that can write text, as the account of this key sees them.
pub async fn models(key: &str) -> Result<Vec<String>, String> {
    let reply = Request::get(MODELS).bearer(key).send().await?;
    if !reply.ok() {
        return Err(refusal(reply.status, &reply.json().unwrap_or_default(), key, "").text);
    }
    let found = writers(&reply.json()?);
    if found.is_empty() { Err("xAI sent no models for this API key".into()) } else { Ok(found) }
}

fn writers(reply: &Value) -> Vec<String> {
    let writes = |model: &&Value| !model["output_modalities"].is_array() || kit::list(&model["output_modalities"]).iter().any(|kind| kind == "text");
    let ids = kit::list(&reply["models"]).iter().filter(writes).map(|model| ui::clean_line(ui::text(model, "id"), 200));
    ids.filter(|id| !id.is_empty()).take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_has_the_whole_conversation() {
        let model = Model { option: "grok-4.3".into(), prompt: "Кратко".into(), temperature: "0.5".into(), ..Model::default() };
        let before = [Turn { question: "a".into(), answer: "b".into(), ..Turn::default() }];
        let made = body(&Question { key: "k", model: &model, before: &before, text: "Привет 👋", stream: true });
        let roles: Vec<&str> = kit::list(&made["messages"]).iter().map(|m| ui::text(m, "role")).collect();
        assert_eq!((roles, &made["temperature"]), (vec!["system", "user", "assistant", "user"], &json!(0.5)));
        let model = Model { prompt: " ".into(), temperature: "1".into(), ..Model::default() };
        let made = body(&Question { key: "k", model: &model, before: &[], text: "x", stream: false });
        assert_eq!(made, json!({"model": "", "stream": false, "messages": [{"role": "user", "content": "x"}]}));
    }

    #[test]
    fn refusals_say_what_to_do() {
        let said = |status, body: Value| refusal(status, &body, "k-1", "grok-9");
        assert!(said(401, Value::Null).key && said(400, json!({"error": "Incorrect API key provided: k-1"})).key);
        assert!(!said(403, json!([])).key && said(429, Value::Null).text.contains("limit"));
        assert_eq!(said(422, json!({"error": {"message": "bad k-1"}})).text, "xAI said: bad [hidden]");
        assert!(said(404, json!("x")).text.contains("\"grok-9\"") && said(400, json!({"error": "Model not found"})).text.contains("command Models"));
        assert!(said(503, Value::Null).text.contains("503") && said(418, Value::Null).text.contains("418"));
    }

    #[test]
    fn only_models_that_write_are_listed() {
        let reply = json!({"models": [{"id": "grok-4.7", "output_modalities": ["text"]}, {"id": "draw", "output_modalities": ["image"]}, {"id": "old"}, {"id": 5}, "x"]});
        assert_eq!(writers(&reply), ["grok-4.7", "old"]);
        assert!(writers(&Value::Null).is_empty());
    }
}
