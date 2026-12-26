//! The requests to the Kimi API of Moonshot AI.
use super::{chats::Turn, models::Model};
use crate::{
    chat::{self, End, Piece},
    kit,
    stream::Call,
    task::{Fault, Run},
};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web::Request};

const CHAT: &str = "https://api.moonshot.ai/v1/chat/completions";
const MODELS: &str = "https://api.moonshot.ai/v1/models";
/// Longer thoughts are not kept with an answer.
const MOST_THOUGHTS: usize = 60_000;
/// Models that Moonshot AI has switched off, or does so at the end of December 2026.
const RETIRED: [&str; 4] = ["kimi-k2", "moonshot-v1", "kimi-latest", "kimi-thinking"];
/// What answers in place of a retired model. Moonshot AI names no successor; this is the oldest model
/// that it goes on offering.
pub const SUCCESSOR: &str = "kimi-k3";

pub fn retired(model: &str) -> bool {
    RETIRED.iter().any(|old| model.starts_with(old))
}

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
        let mut answer = json!({"role": "assistant", "content": turn.answer});
        if !turn.thoughts.is_empty() {
            // The K3 models want their earlier thoughts back.
            answer["reasoning_content"] = json!(turn.thoughts);
        }
        messages.push(answer);
    }
    messages.push(json!({"role": "user", "content": question.text}));
    let mut body = json!({"model": question.model.option, "messages": messages, "stream": question.stream});
    if let Ok(limit) = question.model.max_tokens.parse::<u64>() {
        body["max_completion_tokens"] = json!(limit);
    }
    body
}

/// What a refusal means for the user.
fn refusal(status: u16, reply: &Value, key: &str, model: &str) -> Fault {
    let told = chat::told(reply, key);
    let kind = ui::text(&reply["error"], "type");
    match status {
        401 => Fault::key("Kimi did not accept the API key. Check it in the extension settings."),
        403 => "Your Kimi account may not use this. See platform.kimi.ai.".into(),
        429 if kind.contains("quota") => "Your Kimi account has no credit left. See platform.kimi.ai.".into(),
        429 => "Kimi is busy, or your account has reached a limit. Wait a moment and try again.".into(),
        500.. => format!("Kimi has a problem of its own (error {status}). Try again later.").into(),
        404 => format!("Your Kimi account cannot use the model \"{model}\". Choose another one with the command Models.").into(),
        _ if told.is_empty() => format!("Kimi refused the question (error {status}).").into(),
        _ => format!("Kimi said: {told}").into(),
    }
}

/// Asks the question and writes the answer into `run` as it arrives. The thoughts of the model go
/// to `extra.thoughts`.
pub async fn answer(ctx: &ExtensionContext, run: &Run, question: &Question<'_>) -> Result<(), Fault> {
    let body = body(question);
    let call = Call { service: "Kimi", url: CHAT, key: question.key, body: &body };
    let refused = |status, reply: &Value| refusal(status, reply, question.key, &question.model.option);
    let mut thoughts = String::new();
    let take = |piece: Piece| match piece {
        Piece::Text(text) => run.append(text),
        Piece::Thought(text) => {
            if thoughts.len() <= MOST_THOUGHTS {
                thoughts.push_str(text);
            }
            Ok(())
        }
    };
    let end = chat::answer(ctx, call, refused, take).await?;
    if end == End::Cut {
        run.append("\n\n*The answer ends here because it reached the token limit of the model.*")?;
    }
    if thoughts.len() > MOST_THOUGHTS {
        thoughts.clear();
    }
    // This also says that the answer is complete.
    run.change(|now| {
        if let Some(extra) = now.extra.as_object_mut() {
            extra.insert("thoughts".into(), json!(thoughts));
        }
    });
    Ok(())
}

/// The models that the account of this key can use.
pub async fn models(key: &str) -> Result<Vec<String>, String> {
    let reply = Request::get(MODELS).bearer(key).send().await?;
    if !reply.ok() {
        return Err(refusal(reply.status, &reply.json().unwrap_or_default(), key, "").text);
    }
    let found = offered(&reply.json()?);
    if found.is_empty() { Err("Kimi sent no models for this API key".into()) } else { Ok(found) }
}

fn offered(reply: &Value) -> Vec<String> {
    let ids = kit::list(&reply["data"]).iter().map(|model| ui::text(model, "id")).filter(|id| chat::is_model(id));
    ids.filter(|id| !retired(id)).take(200).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_has_the_whole_conversation() {
        let model = Model { option: "kimi-k3".into(), prompt: "Кратко".into(), max_tokens: "2000".into(), ..Model::default() };
        let before = [Turn { question: "a".into(), answer: "b".into(), thoughts: "c".into(), ..Turn::default() }];
        let made = body(&Question { key: "k", model: &model, before: &before, text: "Привет 👋", stream: true });
        let roles: Vec<&str> = kit::list(&made["messages"]).iter().map(|m| ui::text(m, "role")).collect();
        assert_eq!((roles, &made["max_completion_tokens"], &made["messages"][2]["reasoning_content"]), (vec!["system", "user", "assistant", "user"], &json!(2000), &json!("c")));
        let made = body(&Question { key: "k", model: &Model::default(), before: &[], text: "x", stream: false });
        assert_eq!(made, json!({"model": "", "stream": false, "messages": [{"role": "user", "content": "x"}]}));
    }

    #[test]
    fn refusals_say_what_to_do() {
        let said = |status, body: Value| refusal(status, &body, "k-1", "kimi-9");
        assert!(said(401, Value::Null).key && !said(403, json!([])).key);
        assert!(said(429, json!({"error": {"type": "exceeded_current_quota_error"}})).text.contains("credit") && said(429, Value::Null).text.contains("limit"));
        assert!(said(404, json!("x")).text.contains("\"kimi-9\"") && said(503, Value::Null).text.contains("503") && said(418, Value::Null).text.contains("418"));
        assert_eq!(said(400, json!({"error": {"message": "bad k-1"}})).text, "Kimi said: bad [hidden]");
    }

    #[test]
    fn retired_models_are_not_offered() {
        let reply = json!({"data": [{"id": "kimi-k3"}, {"id": "kimi-k2.6"}, {"id": "moonshot-v1-8k"}, {"id": "kimi-latest"}, {"id": 5}, {"id": "a b"}, "x", {"id": "kimi-k3.2-flash"}]});
        assert_eq!(offered(&reply), ["kimi-k3", "kimi-k3.2-flash"]);
        assert!(offered(&Value::Null).is_empty());
    }
}
