//! Snapzy: starts the functions of the screenshot app Snapzy through its links. macOS only.
use crate::shared;
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const HOME: &str = "https://snapzy.app";

/// The link the app listens to.
fn link(command: &str) -> Option<&'static str> {
    Some(match command {
        "capture-fullscreen" => "snapzy://capture/fullscreen",
        "capture-area" => "snapzy://capture/area",
        "capture-application" => "snapzy://capture/application",
        "capture-active-window" => "snapzy://capture/active-window",
        "capture-area-annotate" => "snapzy://capture/area-annotate",
        "capture-scrolling" => "snapzy://capture/scrolling",
        "capture-ocr" => "snapzy://capture/ocr",
        "capture-object-cutout" => "snapzy://capture/object-cutout",
        "record-screen" => "snapzy://record/screen",
        "record-application" => "snapzy://record/application",
        "open-annotate" => "snapzy://open/annotate",
        "open-video-editor" => "snapzy://open/video-editor",
        "open-cloud-uploads" => "snapzy://open/cloud-uploads",
        "open-capture-history" => "snapzy://open/history",
        "show-shortcuts" => "snapzy://show/shortcuts",
        "open-settings" => "snapzy://settings",
        _ => return None,
    })
}

fn installed(apps: &Value) -> bool {
    shared::list(apps).iter().any(|app| ui::text(app, "name").trim_end_matches(".app").eq_ignore_ascii_case("snapzy"))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, _payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let link = link(command).ok_or("Unknown command")?;
    if !installed(&ctx.host("host.apps.list", json!({})).await?) {
        let message = "This command belongs to the app Snapzy, which is not on this Mac. Open its website?";
        if shared::confirm(ctx, "Snapzy is not installed", message, "Open Website").await? {
            ui::open_url(ctx, HOME).await?;
        }
        return Ok(sdk::no_view("Snapzy is not installed"));
    }
    // The window of Tezbar must not be in the picture.
    ctx.host("host.window.visibility", json!({"visible": false})).await?;
    ui::checked(sdk::open(ctx, link).await?, "Tezbar could not reach Snapzy")?;
    Ok(sdk::no_view(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_found_by_its_name() {
        assert!(installed(&json!([{"name": "Заметки"}, {"name": "Snapzy"}])) && installed(&json!([{"name": "snapzy.app"}])));
        assert!(!installed(&json!([{"name": "Snapzy Helper"}, {"name": null}, 5])) && !installed(&json!({"error": "x"})));
        assert!(link("open-settings").is_some() && link("other").is_none());
    }
}
