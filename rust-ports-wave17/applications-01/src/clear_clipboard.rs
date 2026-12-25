//! Clear Clipboard: one command that leaves an empty clipboard.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    ui::checked(sdk::copy(ctx, "").await?, "Tezbar could not clear the clipboard")?;
    Ok(sdk::no_view("Clipboard cleared"))
}
