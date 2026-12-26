//! Lichess.org: opens the dialog for a new game in the browser.
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const NEW_GAME: &str = "https://lichess.org/?any#hook";

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    ui::open_url(ctx, NEW_GAME).await?;
    Ok(sdk::no_view("Opened Lichess"))
}
