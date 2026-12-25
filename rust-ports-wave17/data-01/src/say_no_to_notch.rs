//! Hides or shows the notch of a MacBook with the app Say No to Notch. macOS only.
use crate::kit;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const BUNDLE: &str = "com.ibluebox.say-no-to-notch";
const STORE: &str = "https://apps.apple.com/app/say-no-to-notch/id1639306886";

/// The address the app listens to, and what to tell the user.
fn order(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "toggle" => ("nonotch://toggle", "Notch switched"),
        // "Yes" answers the question whether the notch should go.
        "disable" => ("nonotch://yes", "Notch hidden"),
        "enable" => ("nonotch://no", "Notch shown"),
        _ => return None,
    })
}

fn installed(apps: &Value) -> bool {
    kit::array(apps).iter().any(|app| ui::text(app, "bundleId").eq_ignore_ascii_case(BUNDLE))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    if !cfg!(target_os = "macos") {
        return Err("Say No to Notch exists only for macOS".into());
    }
    let (address, said) = order(command).ok_or("Unknown command")?;
    if !installed(&ctx.host("host.apps.list", json!({})).await?) {
        let message = "The commands of this extension control the app Say No to Notch, which is not on this Mac. Open its page in the App Store?";
        if !kit::confirm(ctx, "Say No to Notch is not installed", message, "Open App Store").await? {
            return Ok(sdk::no_view("Say No to Notch is not installed"));
        }
        ui::open_url(ctx, STORE).await?;
        return Ok(sdk::no_view("Install the app, then run the command again"));
    }
    ui::checked(sdk::open(ctx, address).await?, "Tezbar could not reach Say No to Notch")?;
    Ok(sdk::no_view(said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_found_by_its_identifier() {
        assert!(installed(&json!([{"name": "x"}, {"name": "Say No to Notch", "bundleId": "com.iBlueBox.Say-No-to-Notch"}])));
        assert!(!installed(&json!([{"name": "Say No to Notch"}])) && !installed(&json!(null)));
        assert!(order("toggle").is_some() && order("other").is_none());
    }
}
