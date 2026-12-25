//! Focus Anchor: tells the macOS app of that name what to focus on.
use crate::kit;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const APP: &str = "com.ashleyhindle.focusanchor";

/// The app takes the text with one byte for each character.
fn address(text: &str) -> Result<String, String> {
    let bytes: Option<Vec<u8>> = text.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect();
    let bytes = bytes.ok_or("Focus Anchor accepts only Latin letters, digits and punctuation this way")?;
    Ok(format!("focusanchor://setCommitment/{}", STANDARD.encode(bytes)))
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let text = ui::clean_line(ui::text(&payload["argumentValues"], "commitment"), 1000);
    if text.is_empty() {
        return Err("Enter what needs your focus".into());
    }
    let address = address(&text)?;
    let apps = ctx.host("host.apps.list", json!({})).await?;
    if !kit::list(&apps).iter().any(|app| ui::text(app, "bundleId") == APP) {
        return Err("Focus Anchor is not installed. Its website no longer offers the app, so this command needs a copy you already have.".into());
    }
    kit::launch(ctx, &address, "Tezbar could not open Focus Anchor").await?;
    Ok(sdk::no_view("Sent to Focus Anchor"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_travels_as_latin_bytes() {
        assert_eq!(address("Write the report").unwrap(), "focusanchor://setCommitment/V3JpdGUgdGhlIHJlcG9ydA==");
        assert_eq!(address("Café").unwrap(), "focusanchor://setCommitment/Q2Fm6Q==");
        assert!(address("Отчёт").is_err() && address("Go 🎯").is_err());
    }
}
