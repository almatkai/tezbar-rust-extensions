//! CJK Text Format Improver: corrects spaces and punctuation of the selected text where Chinese,
//! Japanese or Korean meets Latin letters and digits.
use crate::kit;
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod spacing;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let nothing = || format!("Select some text first, at most {} KB", kit::MAX_TEXT / 1000);
    let text = kit::selection(ctx).await.ok_or_else(nothing)?;
    let better = spacing::improve(&text);
    if better == text {
        return Ok(sdk::no_view("There is nothing to correct in this text"));
    }
    let reply = ctx.host("host.clipboard.pasteText", serde_json::json!({"text": better})).await?;
    ui::checked(reply, "Tezbar could not paste the corrected text")?;
    Ok(sdk::no_view("Text corrected"))
}
