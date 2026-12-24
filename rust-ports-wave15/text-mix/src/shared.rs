//! Host calls and small tools that several extensions of this lane use.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub const RUN: &str = "extension:run-command";
pub const ACT: &str = "extension:invoke-action";
pub const SEARCH: &str = "extension:search-text-changed";

pub fn preference<'a>(payload: &'a Value, name: &str) -> &'a str {
    ui::text(&payload["preferences"], name).trim()
}

pub async fn open_settings(ctx: &ExtensionContext) -> CoreResult {
    let reply = ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    ui::checked(reply, "Tezbar could not open the settings")?;
    Ok(sdk::unchanged())
}

/// The text a host call answered with. Some answers wrap it in an object.
fn plain(reply: Value) -> String {
    let text = reply.as_str().or_else(|| reply["text"].as_str());
    text.unwrap_or_default().to_owned()
}

pub async fn clipboard(ctx: &ExtensionContext) -> Result<String, String> {
    ctx.host("host.clipboard.read", json!({"format": "text"})).await.map(plain)
}

pub async fn selection(ctx: &ExtensionContext) -> Result<String, String> {
    ctx.host("host.selection.read", json!({"kind": "text"})).await.map(plain)
}

/// Pastes into the app the user came from. Tezbar hides its window first.
pub async fn paste(ctx: &ExtensionContext, text: &str) -> Result<(), String> {
    let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
    ui::checked(reply, "Tezbar could not paste the text").map(drop)
}

pub async fn confirm(ctx: &ExtensionContext, message: &str, button: &str) -> Result<bool, String> {
    let question = json!({
        "title": button,
        "message": message,
        "buttons": ["Cancel", button],
        "cancelId": 0,
        "defaultId": 0,
        "type": "warning",
        "primaryAction": {"title": button, "style": "destructive"},
    });
    Ok(ctx.host("host.dialog.confirm", question).await?["response"] == 1)
}

/// Copies a picture. The file only carries it to Tezbar and is deleted afterwards, because a
/// code can hold a password.
pub async fn copy_picture(ctx: &ExtensionContext, png: Vec<u8>) -> Result<(), String> {
    let folder = ctx.paths.temp_dir.clone();
    let file = tokio::task::spawn_blocking(move || -> std::io::Result<tempfile::TempPath> {
        use std::io::Write;
        std::fs::create_dir_all(&folder)?;
        let mut file = tempfile::Builder::new().prefix("code-").suffix(".png").tempfile_in(folder)?;
        file.write_all(&png)?;
        Ok(file.into_temp_path())
    })
    .await
    .map_err(|_| "Drawing the picture was interrupted")?
    .map_err(|_| "The picture could not be prepared")?;
    let path = file.to_string_lossy().into_owned();
    let reply = ctx.host("host.clipboard.writeImage", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not copy the picture").map(drop)
}

/// An unbiased random number from 0 up to, but not including, `limit`.
pub fn below(limit: u128) -> Result<u128, String> {
    let Some(top) = limit.checked_sub(1) else {
        return Err("There is nothing to choose from".into());
    };
    let mask = u128::MAX.checked_shr(top.leading_zeros()).unwrap_or(0);
    loop {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| "The system's random numbers are not available")?;
        let value = u128::from_le_bytes(bytes) & mask;
        if value <= top {
            return Ok(value);
        }
    }
}

/// Adds a notice to a view.
pub fn with_notice(mut reply: Value, notice: &str, success: bool) -> Value {
    reply["effects"] = ui::toast(notice, "", success)["effects"].take();
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_numbers_stay_in_range_and_reach_every_value() {
        assert!(below(0).is_err());
        assert_eq!(below(1).unwrap(), 0);
        let mut seen = [false; 5];
        for _ in 0..500 {
            seen[below(5).unwrap() as usize] = true;
        }
        assert_eq!(seen, [true; 5]);
        assert!(below(u128::MAX).is_ok());
    }
}
