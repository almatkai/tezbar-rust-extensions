//! Blackr: covers the main display with black, so that dust and smudges show while cleaning.
use crate::{kit, launch};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

#[cfg(not(feature = "fixture-network"))]
#[path = "blackr/windows.rs"]
mod screen;
#[cfg(not(feature = "fixture-network"))]
pub use screen::overlay;

/// The first argument of the copy that shows the black window.
pub const OVERLAY: &str = "--overlay";

fn seconds(preference: &Value) -> u32 {
    kit::number(preference, 60.0, 10.0, 600.0).round() as u32
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let seconds = seconds(&payload["preferences"]["durationSeconds"]);
    kit::hide_window(ctx).await?;
    kit::blocking(move || {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        launch::detached(&program, &[OVERLAY.to_owned(), seconds.to_string()])
    })
    .await?;
    // No words: a notice would light up a part of the screen that should be black.
    Ok(sdk::no_view(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_time_is_kept_sensible() {
        assert_eq!(seconds(&json!("90")), 90);
        assert_eq!(seconds(&json!("1")), 10);
        assert_eq!(seconds(&json!("86400")), 600);
        assert_eq!(seconds(&json!("минута")), 60);
        assert_eq!(seconds(&json!(null)), 60);
    }
}
