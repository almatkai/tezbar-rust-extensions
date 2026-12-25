//! OpenAI Speak: reads the selected text aloud.
use crate::{
    kit,
    openai::{self, Voice},
    speech,
};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let key = kit::key(payload, "apiKey", "OpenAI API key")?;
    let name = kit::preference(payload, "defaultVoice");
    let voice = Voice { key, name: if name.is_empty() { "alloy".into() } else { name }, speed: 1.0 };
    let text = match kit::selection(ctx, kit::MAX_TEXT).await {
        Ok(text) => text,
        // Without a selection the command still ends what it started.
        Err(_) if speech::end().await => return Ok(sdk::no_view("Stopped")),
        Err(reason) => return Err(reason),
    };
    let now = speech::status();
    if now.busy() && now.about == text {
        speech::end().await;
        return Ok(sdk::no_view("Stopped"));
    }
    speech::say(&text, &text, openai::speaker(voice)).await.map_err(|fault| fault.text)?;
    Ok(sdk::no_view("Reading aloud. Run the command again to stop."))
}
