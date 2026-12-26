//! The Vercel AI Gateway: which models there are, and how a question is sent.
use super::Message;
use crate::{
    chat::{self, End, Piece},
    kit,
    stream::Call,
    task::Fault,
};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::{ui, web::Request};

const CHAT: &str = "https://ai-gateway.vercel.sh/v1/chat/completions";
const MODELS: &str = "https://ai-gateway.vercel.sh/v1/models";
const CATALOG: &str = "catalog";
const FIRST_MODEL: &str = "openai/gpt-oss-120b";
/// The featured models of Vercel Token Pass, as its documentation lists them in December 2026.
const TOKEN_PASS: [&str; 9] = [
    "moonshotai/kimi-k3",
    "moonshotai/kimi-k3.1-pro",
    "zai/glm-5.3",
    "zai/glm-5.3-flash",
    "zai/glm-5.4",
    "deepseek/deepseek-v4.1-flash",
    "deepseek/deepseek-v4.1-flash-1017",
    "deepseek/deepseek-v4.1-flash-1214",
    "amazon/ergo-1.0",
];

/// The settings of the extension.
#[derive(Clone)]
pub struct Access {
    pub key: String,
    pub token_pass_only: bool,
    /// The models that the forms offer.
    pub models: Vec<String>,
}

impl Access {
    pub fn read(payload: &Value) -> Result<Self, String> {
        let token_pass_only = kit::checked(payload, "tokenPassOnly");
        let models = offered(token_pass_only, &kit::preference(payload, "AI_MODEL"));
        Ok(Self { key: kit::key(payload, "AI_GATEWAY_API_KEY", "AI Gateway API key")?, token_pass_only, models })
    }
}

fn offered(token_pass_only: bool, setting: &str) -> Vec<String> {
    if token_pass_only {
        return TOKEN_PASS.map(str::to_owned).to_vec();
    }
    let mut models: Vec<String> = vec![];
    for model in setting.split(',').map(str::trim).filter(|model| chat::is_model(model)) {
        if !models.iter().any(|known| known == model) {
            models.push(model.to_owned());
        }
    }
    if models.is_empty() { vec![FIRST_MODEL.into()] } else { models }
}

pub fn has_token_pass(model: &str) -> bool {
    TOKEN_PASS.contains(&model)
}

// ---- Questions ----

fn body(access: &Access, model: &str, messages: &[Message]) -> Result<Value, Fault> {
    let mut body = json!({"model": model, "messages": messages, "stream": true});
    if access.token_pass_only {
        if !has_token_pass(model) {
            return Err(Fault::key(format!("{model} is not a Token Pass model. Choose another model, or turn off \"Use Token Pass only\" in the extension settings.")));
        }
        // Without this the gateway would go on with paid providers.
        body["providerOptions"] = json!({"gateway": {"only": ["token-pass"]}});
    }
    Ok(body)
}

fn refusal(status: u16, reply: &Value, key: &str, model: &str) -> Fault {
    let told = chat::told(reply, key);
    let nothing = told.is_empty();
    match status {
        401 => Fault::key("The AI Gateway did not accept the API key. Check it in the extension settings."),
        402 => "Your Vercel team has no AI Gateway credit left, or has reached its budget.".into(),
        404 => format!("The AI Gateway does not know the model \"{model}\". Check its name in the extension settings.").into(),
        429 if nothing => "The AI Gateway has reached a limit. Wait a moment and try again.".into(),
        500.. => format!("The AI Gateway or the provider of {model} has a problem (error {status}). Try again later.").into(),
        _ if nothing => format!("The AI Gateway refused the question (error {status}).").into(),
        _ => format!("The AI Gateway said: {told}").into(),
    }
}

/// Asks one model. `take` gets the text as it arrives.
pub async fn ask(ctx: &ExtensionContext, access: &Access, model: &str, messages: &[Message], mut take: impl FnMut(&str) -> Result<(), Fault> + Send) -> Result<(), Fault> {
    let body = body(access, model, messages)?;
    let call = Call { service: "The AI Gateway", url: CHAT, key: &access.key, body: &body };
    let refused = |status, reply: &Value| refusal(status, reply, &access.key, model);
    let piece = |piece: Piece| match piece {
        Piece::Text(text) => take(text),
        Piece::Thought(_) => Ok(()),
    };
    if chat::answer(ctx, call, refused, piece).await? == End::Cut {
        take("\n\n*The answer ends here because it reached the token limit of the model.*")?;
    }
    Ok(())
}

// ---- The catalog ----

/// One model of the gateway that answers with text.
fn entry(model: &Value) -> Option<Value> {
    let id = Some(ui::text(model, "id")).filter(|id| chat::is_model(id))?;
    let modalities = &model["modalities"]["output"];
    let text_only = modalities.is_null() || matches!(kit::list(modalities), [only] if only == "text");
    (model["type"] == "language" && text_only).then(|| json!({"id": id, "name": kit::line(ui::text(model, "name")), "context": model["context_window"].as_u64()}))
}

/// Loads the list of models and keeps it.
pub async fn refresh(ctx: &ExtensionContext, access: &Access) -> Result<Vec<Value>, String> {
    let reply = Request::get(MODELS).bearer(&access.key).limit(8_000_000).send().await?;
    match reply.status {
        200 => {}
        401 | 403 => return Err("The AI Gateway did not show its models. Check your API key in the extension settings.".into()),
        status => return Err(format!("The models could not be loaded (HTTP {status}). Try again later.")),
    }
    let rows: Vec<Value> = kit::list(&reply.json()?["data"]).iter().filter_map(entry).take(2000).collect();
    if rows.is_empty() {
        return Err("The AI Gateway sent no language models".into());
    }
    let keep = rows.clone();
    let save = move |store: &mut Value| {
        *store = json!({"loaded": kit::now(), "rows": keep});
        Ok(())
    };
    sdk::update_store(ctx, CATALOG, save).await.map_err(|_| "The models could not be saved on this computer")?;
    Ok(rows)
}

/// The models of the gateway, from this computer when they were loaded before.
pub async fn catalog(ctx: &ExtensionContext, access: &Access) -> Result<Vec<Value>, String> {
    let kept = sdk::read_store(ctx, CATALOG).await.unwrap_or_default();
    let mut rows = kit::list(&kept["rows"]).to_vec();
    if rows.is_empty() {
        rows = refresh(ctx, access).await?;
    }
    if access.token_pass_only {
        rows.retain(|row| has_token_pass(ui::text(row, "id")));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(token_pass_only: bool) -> Access {
        Access { key: "k-1".into(), token_pass_only, models: vec![] }
    }

    #[test]
    fn the_setting_lists_the_models() {
        assert_eq!(offered(false, " a/b, c/d ,, a/b, не модель"), ["a/b", "c/d"]);
        assert_eq!((offered(false, " , "), offered(true, "a/b").len()), (vec![FIRST_MODEL.to_owned()], 9));
    }

    #[test]
    fn token_pass_never_falls_back_to_paid_providers() {
        let ask = |only, model: &str| body(&access(only), model, &[Message { role: "user".into(), content: "Привет".into() }]);
        assert_eq!(ask(true, "zai/glm-5.4").unwrap()["providerOptions"], json!({"gateway": {"only": ["token-pass"]}}));
        assert!(ask(true, "openai/gpt-oss-120b").unwrap_err().key);
        assert_eq!(ask(false, "a/b").unwrap(), json!({"model": "a/b", "stream": true, "messages": [{"role": "user", "content": "Привет"}]}));
    }

    #[test]
    fn refusals_say_what_to_do() {
        let said = |status, body: Value| refusal(status, &body, "k-1", "a/b");
        assert!(said(401, Value::Null).key && said(402, Value::Null).text.contains("credit") && said(404, Value::Null).text.contains("\"a/b\""));
        let used_up = json!({"error": {"type": "no_providers_available", "message": "Token Pass credit used up for k-1"}});
        assert_eq!(said(403, used_up).text, "The AI Gateway said: Token Pass credit used up for [hidden]");
        assert!(said(429, Value::Null).text.contains("limit") && said(502, Value::Null).text.contains("502") && said(418, Value::Null).text.contains("418"));
    }

    #[test]
    fn only_models_that_answer_with_text_are_listed() {
        let of = |kind: &str, output: Value| entry(&json!({"id": "a/b", "name": "A\nB", "type": kind, "context_window": 9, "modalities": output}));
        assert_eq!(of("language", Value::Null), Some(json!({"id": "a/b", "name": "A B", "context": 9})));
        assert!(of("language", json!({"output": ["text"]})).is_some() && of("language", json!({"output": ["text", "image"]})).is_none());
        assert!(of("embedding", Value::Null).is_none() && entry(&json!("x")).is_none());
    }
}
