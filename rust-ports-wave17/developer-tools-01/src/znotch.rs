//! Hides, shows or toggles the MacBook notch by handing a link to the zNotch app. macOS only.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, text};

const BUNDLE: &str = "xyz.kondor.znotch";

fn installed(apps: &Value) -> bool {
    apps.as_array().is_some_and(|apps| apps.iter().any(|app| text(app, "bundleId").eq_ignore_ascii_case(BUNDLE)))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let done = match command {
        "hide" => "The notch is hidden",
        "show" => "The notch is shown",
        "toggle" => "The notch was toggled",
        _ => return Err("Unknown command".into()),
    };
    if !installed(&ctx.host("host.apps.list", json!({})).await?) {
        return Err("The zNotch app is not installed. Get it from github.com/zkondor/znotch and try again.".into());
    }
    let link = format!("{BUNDLE}://v1/manage?action={command}");
    ui::checked(sdk::open(ctx, &link).await?, "Tezbar could not reach zNotch")?;
    Ok(sdk::no_view(done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_found_by_its_bundle() {
        assert!(installed(&json!([{"name": "Заметки"}, {"name": "zNotch", "bundleId": "xyz.kondor.zNotch"}])));
        assert!(!installed(&json!([{"name": "zNotch", "bundleId": null}])));
        assert!(!installed(&json!({"error": "x"})));
    }
}