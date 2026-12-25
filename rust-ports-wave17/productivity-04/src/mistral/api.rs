//! The models, the request to the Mistral API and the reading of its answer.
use super::Turn;
use crate::{
    kit,
    stream::{self, Call, Outcome},
    task::{Fault, Run},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

const ADDRESS: &str = "https://api.mistral.ai/v1/chat/completions";
/// The largest picture that is sent.
const MAX_PICTURE: usize = 10 * 1024 * 1024;

pub const DEFAULT: &str = "mistral-small-latest";
const VISION: &str = DEFAULT;
/// Identifier and name. Codestral is the only one that cannot see pictures.
pub const MODELS: [(&str, &str); 5] = [
    (DEFAULT, "Mistral Small"),
    ("mistral-medium-latest", "Mistral Medium"),
    ("mistral-large-latest", "Mistral Large"),
    ("ministral-14b-latest", "Ministral 14B"),
    ("codestral-latest", "Codestral"),
];

/// A model that can be used, for a saved or configured identifier. Mistral has switched off the
/// Pixtral models and names a successor for each.
pub fn model(wanted: &str) -> &'static str {
    let wanted = match wanted {
        "pixtral-12b-latest" => "ministral-14b-latest",
        "pixtral-large-latest" => "mistral-medium-latest",
        other => other,
    };
    MODELS.iter().find(|(id, _)| *id == wanted).map_or(DEFAULT, |(id, _)| id)
}

pub fn name(model: &str) -> &'static str {
    MODELS.iter().find(|(id, _)| *id == model).map_or("Mistral", |(_, name)| name)
}

/// The model for a question that may come with a picture.
pub fn fitting(model: &'static str, picture: bool) -> &'static str {
    if picture && model == "codestral-latest" { VISION } else { model }
}

pub struct Picture {
    pub name: String,
    kind: &'static str,
    bytes: Vec<u8>,
}

impl Picture {
    pub fn new(name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        let kind = match bytes.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => "png",
            [0xff, 0xd8, 0xff, ..] => "jpeg",
            [b'G', b'I', b'F', b'8', ..] => "gif",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
            _ => return Err("Mistral reads PNG, JPEG, WebP and GIF pictures only".into()),
        };
        if bytes.len() > MAX_PICTURE {
            return Err("The picture is larger than 10 MB".into());
        }
        Ok(Self { name: kit::line(name), kind, bytes })
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    pub fn address(&self) -> String {
        format!("data:image/{};base64,{}", self.kind, STANDARD.encode(&self.bytes))
    }
}

pub struct Question<'a> {
    pub key: &'a str,
    pub model: &'a str,
    pub system: &'a str,
    /// Oldest first.
    pub before: &'a [Turn],
    pub text: &'a str,
    pub picture: Option<&'a Picture>,
}

fn body(question: &Question) -> Value {
    let mut messages = vec![];
    if !question.system.trim().is_empty() {
        messages.push(json!({"role": "system", "content": question.system}));
    }
    for turn in question.before {
        messages.push(json!({"role": "user", "content": turn.question}));
        messages.push(json!({"role": "assistant", "content": turn.answer}));
    }
    let content = match question.picture {
        Some(picture) => json!([{"type": "text", "text": question.text}, {"type": "image_url", "image_url": picture.address()}]),
        None => json!(question.text),
    };
    messages.push(json!({"role": "user", "content": content}));
    json!({"model": question.model, "messages": messages, "stream": true})
}

/// The text of a message, which is a string or a list of parts. Parts with thoughts are left out.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        parts => kit::list(parts).iter().filter(|part| part["type"] == "text").map(|part| ui::text(part, "text")).collect(),
    }
}

/// What a refusal means for the user.
fn refusal(status: u16, body: &Value, question: &Question) -> Fault {
    let told = [&body["message"], &body["detail"], &body["error"]["message"], &body["message"]["detail"]];
    let told = told.into_iter().find_map(Value::as_str).unwrap_or_default().replace(question.key, "[hidden]");
    let told = ui::clean_line(&told, 300);
    let name = name(question.model);
    match status {
        401 | 403 => Fault::key("Mistral did not accept the API key. Check it in the extension settings."),
        402 => "Your Mistral account has no credit left.".into(),
        429 => format!("{name} is overloaded, or your account has reached a limit. Choose another model or wait a moment.").into(),
        500.. => format!("Mistral has a problem of its own (error {status}). Try again later.").into(),
        _ if told.is_empty() => format!("Mistral refused the question (error {status}). Try another model.").into(),
        _ if told.to_lowercase().contains("model") => format!("Mistral said: {told}. Choose another model.").into(),
        _ => format!("Mistral said: {told}").into(),
    }
}

/// Asks the question and writes the answer into `run` as it arrives.
pub async fn answer(ctx: &ExtensionContext, run: &Run, question: &Question<'_>) -> Result<(), Fault> {
    let body = body(question);
    let headers = [("authorization", format!("Bearer {}", question.key))];
    let call = Call { service: "Mistral", url: ADDRESS, headers: &headers, body: &body };
    let take = |event: &Value| {
        if event["object"] == "error" || event["error"].is_object() {
            return Err(refusal(400, event, question));
        }
        let choice = &event["choices"][0];
        run.append(&text_of(&choice["delta"]["content"]))?;
        Ok(choice["finish_reason"].is_string())
    };
    match stream::post(ctx, call, take).await? {
        Outcome::Whole(200, reply) => run.append(&text_of(&reply["choices"][0]["message"]["content"]))?,
        Outcome::Whole(status, reply) => return Err(refusal(status, &reply, question)),
        Outcome::Streamed(true) => {}
        Outcome::Streamed(false) => return Err("The connection dropped before the answer was complete.".into()),
    }
    if run.snapshot().text.trim().is_empty() {
        return Err("Mistral sent an empty answer. Try again.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question<'a>(before: &'a [Turn], picture: Option<&'a Picture>) -> Question<'a> {
        Question { key: "k-1", model: DEFAULT, system: " ", before, text: "Привет 👋", picture }
    }

    #[test]
    fn retired_models_have_successors() {
        assert_eq!((model("pixtral-12b-latest"), model("pixtral-large-latest")), ("ministral-14b-latest", "mistral-medium-latest"));
        assert_eq!((model(""), model("gone"), model("codestral-latest")), (DEFAULT, DEFAULT, "codestral-latest"));
        assert_eq!((fitting("codestral-latest", true), fitting("codestral-latest", false)), (VISION, "codestral-latest"));
    }

    #[test]
    fn the_request_has_the_whole_conversation() {
        let turn = Turn { question: "a".into(), answer: "b".into(), ..Turn::default() };
        let made = body(&question(std::slice::from_ref(&turn), None));
        let roles: Vec<&str> = kit::list(&made["messages"]).iter().map(|m| ui::text(m, "role")).collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        assert_eq!(made["messages"][2]["content"], "Привет 👋");
        let picture = Picture::new("x.png", vec![0x89, b'P', b'N', b'G']).unwrap();
        let made = body(&question(&[], Some(&picture)));
        assert_eq!(made["messages"][0]["content"][1], json!({"type": "image_url", "image_url": "data:image/png;base64,iVBORw=="}));
    }

    #[test]
    fn only_known_pictures_are_taken() {
        assert!(Picture::new("a", b"RIFF1234WEBPx".to_vec()).is_ok() && Picture::new("a", vec![0xff, 0xd8, 0xff]).is_ok());
        for bad in [vec![], b"RIFF".to_vec(), "<svg/>".into()] {
            assert!(Picture::new("a", bad).is_err());
        }
        let mut large = vec![0x89, b'P', b'N', b'G'];
        large.resize(MAX_PICTURE + 1, 0);
        assert!(Picture::new("a", large).is_err_and(|text| text.contains("10 MB")));
    }

    #[test]
    fn answers_and_refusals_are_read() {
        assert_eq!(text_of(&json!([{"type": "thinking", "thinking": []}, {"type": "text", "text": "да"}])), "да");
        assert_eq!((text_of(&json!("x")), text_of(&Value::Null)), ("x".into(), String::new()));
        let said = |status, body: Value| refusal(status, &body, &question(&[], None));
        assert!(said(401, Value::Null).key && said(429, Value::Null).text.contains("Mistral Small is overloaded"));
        assert_eq!(said(422, json!({"message": "bad k-1"})).text, "Mistral said: bad [hidden]");
        assert!(said(400, json!({"message": "Invalid model: x"})).text.ends_with("Choose another model."));
        assert!(said(503, json!([])).text.contains("503") && said(404, json!("x")).text.contains("404"));
    }
}
