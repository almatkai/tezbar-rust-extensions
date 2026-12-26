//! YASB: controls the status bar for Windows through its command line program `yasbc`.
//!
//! `yasbc` ends with success also when it could not reach the bar, so what it prints decides.
use serde_json::Value;
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

#[cfg(windows)]
mod program;

#[cfg(windows)]
pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    program::handle(ctx, command, op, payload, state).await
}

#[cfg(not(windows))]
pub async fn handle(_: &ExtensionContext, _: &str, _: &str, _: &Value, _: &mut Value) -> CoreResult {
    Err("YASB exists only on Windows".into())
}
