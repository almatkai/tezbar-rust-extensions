//! One question to a service that speaks the chat completions protocol of OpenAI: OpenAI itself,
//! OpenRouter, Groq, Perplexity, Ollama, or an address the user typed.
use crate::{
    kit,
    stream::{self, Call, Outcome},
    task::Fault,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub struct Service<'a> {
    pub name: &'a str,
    /// The address without `/chat/completions`.
    pub base: &'a str,
    /// Empty for a service without a key.
    pub key: &'a str,
}

/// What came with the text.
#[derive(Debug, Default, PartialEq)]
pub struct Told {
    pub usage: Value,
    pub model: String,
    /// The answer reached its length limit.
    pub cut: bool,
    pub withheld: bool,
}

impl Told {
    /// A line for below the answer.
    pub fn note(&self) -> &'static str {
        match (self.cut, self.withheld) {
            (true, _) => "The answer reached its length limit, so it may be cut off.",
            (_, true) => "The service withheld a part of the answer because of its content rules.",
            _ => "",
        }
    }

    /// Takes in a whole answer or one event. Returns whether the answer is complete.
    fn take(&mut self, body: &Value) -> bool {
        if body["usage"].is_object() {
            self.usage = body["usage"].clone();
        }
        if self.model.is_empty() {
            self.model = ui::clean_line(ui::text(body, "model"), 200);
        }
        let reason = body["choices"][0]["finish_reason"].as_str().unwrap_or_default();
        self.cut |= reason == "length";
        self.withheld |= reason == "content_filter";
        !reason.is_empty()
    }
}

/// Sends `body` and hands over the text as it arrives. An empty answer is a failure.
pub async fn ask(ctx: &ExtensionContext, service: &Service<'_>, body: &Value, mut piece: impl FnMut(&str) -> Result<(), Fault> + Send) -> Result<Told, Fault> {
    let url = format!("{}/chat/completions", service.base.trim_end_matches('/'));
    let headers = if service.key.is_empty() { vec![] } else { vec![("Authorization", format!("Bearer {}", service.key))] };
    let call = Call { service: service.name, url: &url, headers: &headers, body, allow_http: true };
    let (mut told, mut any) = (Told::default(), false);
    let mut add = |text: &str| {
        any |= !text.trim().is_empty();
        if text.is_empty() { Ok(()) } else { piece(text) }
    };
    let outcome = stream::post(ctx, call, |event| {
        if let Some(fault) = refusal(service, 200, event) {
            return Err(fault);
        }
        add(ui::text(&event["choices"][0]["delta"], "content"))?;
        Ok(told.take(event))
    })
    .await?;
    match outcome {
        Outcome::Streamed(true) => {}
        Outcome::Streamed(false) => return Err("The connection ended before the answer was complete.".into()),
        Outcome::Whole(status, body) => {
            if let Some(fault) = refusal(service, status, &body) {
                return Err(fault);
            }
            let message = &body["choices"][0]["message"];
            if !message.is_object() {
                return Err(format!("{} sent an answer Tezbar could not read.", service.name).into());
            }
            let refused = ui::clean_line(ui::text(message, "refusal"), 300);
            if !refused.is_empty() {
                return Err(format!("The model declined: {refused}").into());
            }
            add(ui::text(message, "content"))?;
            told.take(&body);
        }
    }
    match (any, told.cut) {
        (true, _) => Ok(told),
        (_, true) => Err("The model used all its tokens before it began to answer. Allow more tokens.".into()),
        _ => Err("The model returned an empty answer. Try again.".into()),
    }
}

/// Explains a refusal. A stream reports some with the status 200.
fn refusal(service: &Service<'_>, status: u16, body: &Value) -> Option<Fault> {
    let inner = [&body["error"], &body["choices"][0]["error"]].into_iter().find(|e| !e.is_null());
    if (200..300).contains(&status) && inner.is_none() {
        return None;
    }
    let Service { name, key, .. } = service;
    let code = inner.and_then(|e| kit::number(&e["code"])).filter(|c| (400.0..600.0).contains(c)).map_or(status, |c| c as u16);
    let said = kit::said(&json!({"error": inner, "message": body["message"], "detail": body["detail"]}), key);
    let word = inner.map(|e| ui::text(e, "code")).unwrap_or_default();
    Some(match code {
        401 => Fault::key(format!("{name} rejected the API key. Check it in the extension settings.")),
        402 => format!("Your {name} credit is used up.").into(),
        429 if word == "insufficient_quota" => format!("{name} says this account has no credit left. Check its billing page.").into(),
        429 => format!("{name} is limiting your requests. Wait a moment and try again.").into(),
        404 if said.is_empty() => Fault::key(format!("{name} does not know this model or address. Check both in the extension settings.")),
        404 => Fault::key(format!("{name} could not find what was asked for: {said}")),
        500..=599 if said.is_empty() => format!("{name} is having problems (HTTP {code}). Try again later.").into(),
        _ if said.is_empty() => format!("{name} refused the request (HTTP {code}).").into(),
        _ => format!("{name} refused the request: {said}").into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_say_what_to_do_and_never_contain_the_key() {
        let service = Service { name: "Groq", base: "", key: "k-1" };
        let of = |status: u16, body: Value| refusal(&service, status, &body);
        assert_eq!(of(200, json!({"choices": []})), None);
        assert!(of(401, json!({})).unwrap().key);
        assert!(of(200, json!({"error": {"code": 402, "message": "x"}})).unwrap().text.contains("credit"));
        assert!(of(429, json!({"error": {"code": "insufficient_quota"}})).unwrap().text.contains("billing"));
        assert!(of(429, json!(null)).unwrap().text.contains("limiting"));
        assert!(of(404, json!({"error": {"message": "No model x"}})).unwrap().text.contains("No model x"));
        assert_eq!(of(400, json!({"error": {"message": "k-1 is bad"}})).unwrap().text, "Groq refused the request: [hidden] is bad");
        assert!(of(400, json!({"error": "plain words"})).unwrap().text.contains("plain words"));
        assert!(of(503, json!("x")).unwrap().text.contains("503"));
        assert!(of(200, json!({"choices": [{"error": {"code": 502, "message": "Upstream"}}]})).unwrap().text.contains("Upstream"));
    }

    #[test]
    fn the_end_of_an_answer_is_recognised() {
        let mut told = Told::default();
        assert!(!told.take(&json!({"model": "m", "choices": [{"delta": {"content": "a"}, "finish_reason": null}]})));
        assert!(told.take(&json!({"choices": [{"finish_reason": "length"}]})));
        assert!(!told.take(&json!({"choices": [], "usage": {"total_tokens": 3}})));
        assert!(told.cut && told.note().contains("cut off"));
        assert_eq!((told.model.as_str(), &told.usage["total_tokens"]), ("m", &json!(3)));
    }
}
