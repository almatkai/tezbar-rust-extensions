pub mod favorites;
pub mod manage_providers;
pub mod ocr;
pub mod search;

use serde_json::json;
use tezbar_extension_sdk::ExtensionContext;

async fn confirm_removal(
    ctx: &ExtensionContext,
    title: &str,
    message: &str,
    action: &str,
) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({
                "title": title,
                "message": message,
                "type": "warning",
                "buttons": ["Cancel", action],
                "cancelId": 0,
                "defaultId": 0,
            }),
        )
        .await
        .map_err(|_| "Could not show the confirmation dialog".to_string())?;
    Ok(reply["response"].as_u64() == Some(1))
}
