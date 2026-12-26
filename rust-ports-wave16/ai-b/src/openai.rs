//! One question to a chat completions service: OpenAI, or a compatible one the user configured.
use crate::{kit, task::Fault};
use serde_json::{json, Value};
use tezbar_port_kit::{ui, web::{Reply, Request}};

pub const OPENAI: &str = "https://api.openai.com/v1";

#[derive(Default)]
pub struct Question<'a> {
    pub key: &'a str,
    /// The address of the service, without `/chat/completions`.
    pub base: &'a str,
    pub model: &'a str,
    pub system: &'a str,
    pub user: &'a str,
    pub temperature: f64,
    /// The answer has to be a JSON object.
    pub json: bool,
    /// The name of the setting that holds the model, if there is one.
    pub setting: &'a str,
}

#[derive(Debug, PartialEq)]
pub struct Answer {
    pub text: String,
    /// The model that answered.
    pub model: String,
}

/// OpenAI switched models off that the settings may still hold. `Some((new, gone))` gives a current
/// model of the same class, and whether the old one is gone already (as of December 2026).
/// Source: https://developers.openai.com/api/docs/deprecations
fn successor(model: &str) -> Option<(&'static str, bool)> {
    Some(match model {
        "gpt-3.5-turbo" | "gpt-4.1-nano" | "gpt-5-nano" => ("gpt-6-luna", true),
        "gpt-5-mini" | "o4-mini" => ("gpt-6.1-terra", true),
        "gpt-4" | "gpt-4-turbo" | "gpt-5" | "o1" | "o3" | "o3-mini" => ("gpt-6.2-sol", true),
        "gpt-4o" | "gpt-4.1" | "gpt-4o-mini" | "gpt-4.1-mini" => ("gpt-6-luna", false),
        _ => return None,
    })
}

/// Models that think first. They accept no temperature.
fn reasons(model: &str) -> bool {
    let name = model.rsplit('/').next().unwrap_or(model);
    ["gpt-5", "gpt-6", "o1", "o3", "o4"].iter().any(|start| name.starts_with(start))
}

fn body(question: &Question<'_>, model: &str) -> Value {
    let mut messages = vec![];
    if !question.system.is_empty() {
        messages.push(json!({"role": "system", "content": question.system}));
    }
    messages.push(json!({"role": "user", "content": question.user}));
    let mut body = json!({"model": model, "messages": messages});
    if !reasons(model) {
        body["temperature"] = json!(question.temperature);
    } else if question.base == OPENAI {
        body["reasoning_effort"] = json!("low");
    }
    if question.json {
        body["response_format"] = json!({"type": "json_object"});
    }
    body
}

pub async fn ask(question: &Question<'_>) -> Result<Answer, Fault> {
    let next = successor(question.model).filter(|_| question.base == OPENAI);
    let model = next.filter(|(_, gone)| *gone).map_or(question.model, |(new, _)| new);
    let reply = send(question, model).await?;
    match next {
        Some((new, false)) if unknown_model(&reply) => answer(send(question, new).await?, question, new),
        _ => answer(reply, question, model),
    }
}

async fn send(question: &Question<'_>, model: &str) -> Result<Reply, Fault> {
    let url = format!("{}/chat/completions", question.base.trim_end_matches('/'));
    let mut request = Request::post(url, body(question, model)).bearer(question.key).timeout(90);
    if question.base.starts_with("http://") {
        // Only an address the user typed can start like this, for a model on their own network.
        request = request.allow_http();
    }
    Ok(request.send().await?)
}

fn unknown_model(reply: &Reply) -> bool {
    let body = reply.json().unwrap_or_default();
    reply.status == 404 || body["error"]["code"] == "model_not_found"
}

fn answer(reply: Reply, question: &Question<'_>, model: &str) -> Result<Answer, Fault> {
    let service = if question.base == OPENAI { "OpenAI" } else { "The AI service" };
    let body = reply.json().unwrap_or_default();
    let said = kit::said(&body, question.key);
    let code = ui::text(&body["error"], "code");
    match reply.status {
        200..=299 => {}
        401 => return Err(Fault::key(format!("{service} rejected the API key. Check it in the extension settings."))),
        429 if code == "insufficient_quota" => return Err(format!("{service} says this account has no credit left. Check its billing page.").into()),
        400 | 404 if code == "model_not_found" && !question.setting.is_empty() => {
            let (model, setting) = (ui::clean_line(model, 100), question.setting);
            return Err(format!("{service} has no model \"{model}\". Change \"{setting}\" in the extension settings.").into());
        }
        404 if said.is_empty() => return Err(format!("{service} does not know the model or the address. Check them in the extension settings.").into()),
        404 => return Err(format!("{service} could not find what was asked for: {said}").into()),
        _ => {
            kit::read(reply, question.key)?;
        }
    }
    let choice = &body["choices"][0];
    let text = ui::text(&choice["message"], "content").trim();
    match choice["finish_reason"].as_str() {
        Some("length") => return Err("The answer was cut off because it is too long. Use a shorter text.".into()),
        Some("content_filter") => return Err(format!("{service} withheld the answer because of its content rules.").into()),
        _ => {}
    }
    if text.is_empty() {
        let refusal = ui::clean_line(ui::text(&choice["message"], "refusal"), 300);
        return Err(match (refusal.is_empty(), body["choices"].is_array()) {
            (false, _) => format!("The model declined: {refusal}").into(),
            (true, true) => "The model returned an empty answer. Try again.".into(),
            (true, false) => format!("{service} sent an answer Tezbar could not read.").into(),
        });
    }
    let used = ui::text(&body, "model");
    let used = if used.is_empty() { model.to_owned() } else { ui::clean_line(used, 100) };
    Ok(Answer { text: text.to_owned(), model: used })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(status: u16, body: Value) -> Result<Answer, Fault> {
        let reply = Reply { status, headers: Default::default(), body: body.to_string().into_bytes() };
        answer(reply, &Question { key: "sk-1", base: OPENAI, ..Question::default() }, "m")
    }

    #[test]
    fn answers_and_refusals_are_told_apart() {
        let said = |text: &str, end: &str| json!({"model": "m-1", "choices": [{"message": {"content": text}, "finish_reason": end}]});
        assert_eq!(read(200, said(" Привет ", "stop")), Ok(Answer { text: "Привет".into(), model: "m-1".into() }));
        assert!(read(200, said("Half", "length")).unwrap_err().text.contains("cut off"));
        assert!(read(200, said("", "stop")).unwrap_err().text.contains("empty"));
        assert!(read(200, json!({"choices": [{"message": {"content": null, "refusal": "No."}}]})).unwrap_err().text.contains("declined: No."));
        assert!(read(200, json!([1])).unwrap_err().text.contains("could not read"));
    }

    #[test]
    fn failures_name_the_way_out() {
        assert!(read(401, json!({})).unwrap_err().key);
        assert!(read(429, json!({"error": {"code": "insufficient_quota"}})).unwrap_err().text.contains("credit"));
        assert!(read(429, json!({})).unwrap_err().text.contains("rate limiting"));
        assert!(read(404, json!({"error": {"message": "No model"}})).unwrap_err().text.contains("No model"));
        let gone = Reply { status: 404, headers: Default::default(), body: br#"{"error": {"code": "model_not_found", "message": "x"}}"#.to_vec() };
        let told = answer(gone, &Question { base: OPENAI, setting: "AI Model", ..Question::default() }, "m-1").unwrap_err().text;
        assert_eq!(told, "OpenAI has no model \"m-1\". Change \"AI Model\" in the extension settings.");
        assert!(!read(400, json!({"error": {"message": "sk-1 is wrong"}})).unwrap_err().text.contains("sk-1"));
        assert!(read(503, json!({})).unwrap_err().text.contains("503"));
    }

    #[test]
    fn saved_models_have_successors() {
        assert_eq!((successor("gpt-5-mini"), successor("gpt-5-nano")), (Some(("gpt-6.1-terra", true)), Some(("gpt-6-luna", true))));
        assert_eq!((successor("gpt-4"), successor("gpt-4.1-mini")), (Some(("gpt-6.2-sol", true)), Some(("gpt-6-luna", false))));
        for current in ["gpt-6-luna", "gpt-6.1-terra", "gpt-6.2-sol", "my-model"] {
            assert_eq!(successor(current), None);
        }
    }

    #[test]
    fn requests_fit_the_model() {
        let question = Question { base: OPENAI, user: "a", temperature: 0.2, json: true, ..Question::default() };
        let old = body(&question, "gpt-4o-mini");
        assert_eq!((&old["temperature"], &old["reasoning_effort"]), (&json!(0.2), &Value::Null));
        assert_eq!(old["messages"].as_array().map(Vec::len), Some(1));
        let new = body(&question, "gpt-6-luna");
        assert_eq!((&new["temperature"], &new["reasoning_effort"]), (&Value::Null, &json!("low")));
        let other = body(&Question { base: "http://localhost:1234/v1", ..question }, "openai/gpt-5.5");
        assert_eq!((&other["temperature"], &other["reasoning_effort"]), (&Value::Null, &Value::Null));
    }
}
