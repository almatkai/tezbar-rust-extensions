//! Typer: five commands that each paste one text saved in the command's settings.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let number = command.trim_start_matches("command");
    let text = ui::text(&payload["preferences"], &format!("typer{command}"));
    if text.is_empty() {
        ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
        return Ok(sdk::no_view(&format!("Enter the text for Text {number} in its settings first")));
    }
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text")?;
    Ok(sdk::no_view(&format!("Pasted Text {number}")))
}