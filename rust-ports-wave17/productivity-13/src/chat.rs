//! A question to a service that speaks the "chat completions" format, for Kimi and AI by Vercel.
use crate::{
    stream::{self, Call, Outcome},
    task::Fault,
};
use serde_json::Value;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

pub enum Piece<'a> {
    Text(&'a str),
    /// What a model writes down before it answers.
    Thought(&'a str),
}

/// How an answer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Whole,
    /// The limit of tokens was reached.
    Cut,
}

fn pieces<'a>(part: &'a Value) -> [Piece<'a>; 2] {
    let thought = ["reasoning_content", "reasoning"].into_iter().map(|name| ui::text(part, name)).find(|text| !text.is_empty()).unwrap_or_default();
    [Piece::Thought(thought), Piece::Text(ui::text(part, "content"))]
}

fn end(choice: &Value) -> Option<End> {
    choice["finish_reason"].as_str().map(|reason| if reason == "length" { End::Cut } else { End::Whole })
}

/// Sends the question. `take` gets the answer in pieces, `refused` explains a refusal.
pub async fn answer(
    ctx: &ExtensionContext,
    call: Call<'_>,
    refused: impl Fn(u16, &Value) -> Fault + Send + Sync,
    mut take: impl FnMut(Piece) -> Result<(), Fault> + Send,
) -> Result<End, Fault> {
    let service = call.service.to_owned();
    let (mut text, mut last) = (false, None);
    let mut give = |part: &Value| {
        for piece in pieces(part) {
            text |= matches!(piece, Piece::Text(text) if !text.trim().is_empty());
            take(piece)?;
        }
        Ok::<(), Fault>(())
    };
    let each = |event: &Value| {
        if !event["error"].is_null() {
            let status = event["error"]["code"].as_u64().or_else(|| event["error"]["status"].as_u64()).and_then(|code| u16::try_from(code).ok());
            return Err(refused(status.filter(|code| *code >= 400).unwrap_or(400), event));
        }
        let choice = &event["choices"][0];
        give(&choice["delta"])?;
        last = last.or(end(choice));
        Ok(last.is_some())
    };
    let ended = match stream::post(ctx, call, each).await? {
        Outcome::Whole(200, reply) => {
            let choice = &reply["choices"][0];
            give(&choice["message"])?;
            end(choice).or(Some(End::Whole))
        }
        Outcome::Whole(status, reply) => return Err(refused(status, &reply)),
        Outcome::Streamed(true) => last.or(Some(End::Whole)),
        Outcome::Streamed(false) => None,
    };
    let ended = ended.ok_or("The connection dropped before the answer was complete.")?;
    match (text, ended) {
        (true, _) => Ok(ended),
        (false, End::Cut) => Err("The model used all its tokens for thinking. Allow more tokens, or ask a simpler question.".into()),
        (false, End::Whole) => Err(format!("{service} sent an empty answer. Try again.").into()),
    }
}

/// The explanation in a refusal, without the key.
pub fn told(reply: &Value, key: &str) -> String {
    let text = [&reply["error"]["message"], &reply["error"], &reply["message"]].into_iter().find_map(Value::as_str).unwrap_or_default();
    let text = if key.is_empty() { text.to_owned() } else { text.replace(key, "[hidden]") };
    ui::clean_line(&text, 300)
}

/// A model name as services use it, such as "openai/gpt-oss-120b".
pub fn is_model(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refusals_do_not_repeat_the_key() {
        assert_eq!(told(&json!({"error": {"message": "bad sk-1\nkey"}}), "sk-1"), "bad [hidden] key");
        assert_eq!((told(&json!({"error": "x"}), ""), told(&json!([]), "k"), told(&Value::Null, "k")), ("x".into(), String::new(), String::new()));
    }

    #[test]
    fn ends_and_names() {
        assert_eq!((end(&json!({"finish_reason": "length"})), end(&json!({"finish_reason": "stop"})), end(&json!({"finish_reason": null}))), (Some(End::Cut), Some(End::Whole), None));
        assert!(is_model("zai/glm-5.4") && !is_model("") && !is_model("a b") && !is_model("модель"));
    }
}
