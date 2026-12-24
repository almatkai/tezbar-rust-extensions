//! Craft CMS: the documentation search and the plugin store.
mod docs;
mod plugins;

use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match command {
        "search-docs" => docs::handle(ctx, op, payload, state).await,
        "search-plugins" => plugins::handle(ctx, op, payload, state).await,
        _ => Err("Unknown command".into()),
    }
}
