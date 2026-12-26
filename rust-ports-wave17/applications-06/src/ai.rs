//! Requests to the services that write text. The key goes into a header, is never part of an
//! address or a message, and is not sent on after a redirect, because none is followed.
use crate::kit::{self, text, Fault};
use serde_json::{json, Value};
use tezbar_extension_sdk as sdk;
use tezbar_port_kit::{
    ui,
    web::{Body, Request},
};

const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Service {
    OpenRouter,
    OpenAi,
    Anthropic,
    Google,
}

/// A text, and why it is not complete if the service stopped early.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub text: String,
    pub cut: Option<String>,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Self::OpenRouter => "OpenRouter",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Google => "Google Gemini",
        }
    }

    fn request(self, model: &str, prompt: &str) -> Request {
        let message = json!([{"role": "user", "content": prompt}]);
        match self {
            Self::OpenRouter => Request::post("https://openrouter.ai/api/v1/chat/completions", json!({"model": model, "messages": message})),
            Self::OpenAi => Request::post("https://api.openai.com/v1/responses", json!({"model": model, "input": prompt})),
            Self::Anthropic => {
                let body = json!({"model": model, "max_tokens": 4096, "messages": message});
                Request::post("https://api.anthropic.com/v1/messages", body).header("anthropic-version", "2023-06-01")
            }
            Self::Google => {
                let model = sdk::encode_component(model.trim_start_matches("models/"));
                let url = format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
                Request::post(url, json!({"contents": [{"parts": [{"text": prompt}]}]}))
            }
        }
    }

    pub fn signed(self, request: Request, key: &str) -> Request {
        match self {
            Self::OpenRouter | Self::OpenAi => request.bearer(key),
            Self::Anthropic => request.header("x-api-key", key),
            Self::Google => request.header("x-goog-api-key", key),
        }
    }

    pub async fn ask(self, key: &str, model: &str, prompt: &str) -> Result<Answer, Fault> {
        let reply = send(self.signed(self.request(model, prompt), key), self.name(), key).await?;
        let answer = self.answer(&reply);
        if answer.text.is_empty() {
            let why = answer.cut.unwrap_or_else(|| "Try again, or choose another model.".into());
            return Err(Fault::titled("Empty Answer", format!("{} returned no text. {why}", self.name())));
        }
        Ok(answer)
    }

    fn answer(self, reply: &Value) -> Answer {
        let join = |parts: &Value, kind: &str| -> String {
            let wanted = kit::array(parts).iter().filter(|part| kind.is_empty() || part["type"] == kind);
            // Gemini marks its notes to itself.
            wanted.filter(|part| part["thought"] != true).map(|part| text(part, "text")).collect()
        };
        let (said, cut) = match self {
            Self::OpenRouter => {
                let choice = &reply["choices"][0];
                (text(&choice["message"], "content").to_owned(), text(choice, "finish_reason") == "length")
            }
            Self::OpenAi => {
                let parts: String = kit::array(&reply["output"]).iter().map(|item| join(&item["content"], "output_text")).collect();
                (parts, reply["status"] == "incomplete")
            }
            Self::Anthropic => {
                let reason = text(reply, "stop_reason");
                (join(&reply["content"], "text"), matches!(reason, "max_tokens" | "model_context_window_exceeded"))
            }
            Self::Google => {
                let candidate = &reply["candidates"][0];
                (join(&candidate["content"]["parts"], ""), candidate["finishReason"] == "MAX_TOKENS")
            }
        };
        let cut = cut.then(|| format!("{} stopped before the text was finished, usually at a length limit.", self.name()));
        Answer { text: ui::bounded(&said.replace("\r\n", "\n"), LIMIT).trim().to_owned(), cut }
    }
}

/// The words of a service about a refused request, without the key.
fn said(body: &Value, key: &str) -> String {
    let error = &body["error"];
    let words = error["message"].as_str().or(error[0]["message"].as_str()).or(error.as_str()).or(body["message"].as_str());
    let words = words.unwrap_or_default().to_owned();
    let words = if key.is_empty() { words } else { words.replace(key, "[hidden]") };
    ui::clean_line(&words, 300)
}

/// Sends a request once and explains a refusal.
pub async fn send(request: Request, name: &str, key: &str) -> Result<Value, Fault> {
    let reply = request.limit(LIMIT).timeout(60).send().await?;
    let body = reply.json().unwrap_or_default();
    // Some services report a failure with the status 200.
    let code = body["error"]["code"].as_u64().and_then(|code| u16::try_from(code).ok()).filter(|code| *code >= 400);
    let status = if reply.ok() { code.unwrap_or(reply.status) } else { reply.status };
    if (200..300).contains(&status) && body["error"].is_null() {
        return if body.is_object() { Ok(body) } else { Err(kit::unreadable(name)) };
    }
    let words = said(&body, key);
    let lower = words.to_lowercase();
    let unknown = status == 404 || lower.contains("model") && ["not found", "not exist", "not a valid", "deprecated", "no longer", "decommissioned", "invalid model"].iter().any(|part| lower.contains(part));
    let with = |sentence: String| if words.is_empty() { sentence } else { format!("{sentence} It says: {words}") };
    Err(match status {
        401 => Fault::setup("Key Refused", format!("{name} did not accept the API key. Check it in the extension settings.")),
        // Google answers a wrong key with 400.
        400 | 403 if lower.contains("api key") => Fault::setup("Key Refused", format!("{name} did not accept the API key. Check it in the extension settings.")),
        _ if unknown => Fault::setup("Model Not Available", with(format!("{name} does not offer this model. Choose another model, for example in the extension settings."))),
        402 => Fault::titled("No Credit", with(format!("Your {name} account has no credit left."))),
        413 => Fault::titled("Text Too Long", format!("This text is too long for {name}. Use a shorter one.")),
        429 => Fault::titled("Too Many Requests", with(format!("{name} is limiting your requests. Wait a moment, then try again."))),
        500..=599 => Fault::titled("Service Trouble", format!("{name} has problems at the moment (HTTP {status}). Try again later.")),
        _ => Fault::titled("Request Refused", with(format!("{name} refused the request (HTTP {status})."))),
    })
}

/// The text models of OpenRouter, the most used ones first, as pairs of id and name.
pub async fn openrouter_models(key: &str) -> Result<Vec<(String, String)>, Fault> {
    let url = "https://openrouter.ai/api/v1/models?output_modalities=text&sort=most-popular";
    let request = || Service::OpenRouter.signed(Request::get(url).limit(12 * 1024 * 1024).body(Body::Empty), key);
    let reply = kit::judge(kit::read(request).await?, "OpenRouter")?;
    let rows = reply["data"].as_array().ok_or_else(|| kit::unreadable("OpenRouter"))?;
    let model = |row: &Value| {
        let (id, name) = (ui::clean_line(row["id"].as_str()?, 200), ui::clean_line(row["name"].as_str()?, 200));
        (!id.is_empty()).then(|| (id.clone(), if name.is_empty() { id } else { name }))
    };
    Ok(rows.iter().filter_map(model).take(400).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_service_has_its_own_answer() {
        let cases = [
            (Service::OpenRouter, json!({"choices": [{"message": {"content": " Чай\r\n"}, "finish_reason": "stop"}]})),
            (Service::OpenAi, json!({"output": [{"type": "reasoning"}, {"content": [{"type": "output_text", "text": "Чай"}, {"type": "refusal", "text": "x"}]}], "status": "completed"})),
            (Service::Anthropic, json!({"content": [{"type": "thinking", "text": "x"}, {"type": "text", "text": "Чай"}], "stop_reason": "end_turn"})),
            (Service::Google, json!({"candidates": [{"content": {"parts": [{"text": "x", "thought": true}, {"text": "Чай"}]}, "finishReason": "STOP"}]})),
        ];
        for (service, reply) in cases {
            assert_eq!(service.answer(&reply), Answer { text: "Чай".into(), cut: None }, "{service:?}");
            for odd in [json!([]), json!({"choices": 1, "output": "x", "content": {}, "candidates": [[]]}), Value::Null] {
                assert_eq!(service.answer(&odd), Answer::default());
            }
        }
        let cut = [
            (Service::OpenRouter, json!({"choices": [{"message": {"content": "a"}, "finish_reason": "length"}]})),
            (Service::OpenAi, json!({"output": [], "status": "incomplete"})),
            (Service::Anthropic, json!({"content": [], "stop_reason": "max_tokens"})),
            (Service::Google, json!({"candidates": [{"finishReason": "MAX_TOKENS"}]})),
        ];
        assert!(cut.iter().all(|(service, reply)| service.answer(reply).cut.is_some()));
    }

    #[test]
    fn a_key_never_reaches_a_message() {
        assert_eq!(said(&json!({"error": {"message": "Key sk-1 is\nwrong"}}), "sk-1"), "Key [hidden] is wrong");
        assert_eq!(said(&json!({"error": "No"}), ""), "No");
        assert_eq!(said(&json!([1]), "k"), "");
    }

    #[test]
    fn the_model_cannot_change_the_address() {
        let request = Service::Google.request("models/../x?key=1", "p");
        assert_eq!(request.url, "https://generativelanguage.googleapis.com/v1beta/models/..%2Fx%3Fkey%3D1:generateContent");
    }
}
