//! Dashlane: opens the vault of the web app.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const VAULT: &str = "https://app.dashlane.com";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    ui::open_url(ctx, VAULT).await?;
    Ok(sdk::no_view("Opened Dashlane"))
}
