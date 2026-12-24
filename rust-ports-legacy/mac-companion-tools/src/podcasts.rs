use crate::{effect, installed, RUN};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const COMMANDS: &[&str] = &[
    "play",
    "pause",
    "togglePlayPause",
    "rewind",
    "skipThirtySeconds",
];

pub struct Podcasts;

impl Extension for Podcasts {
    fn id(&self) -> &'static str {
        "com.tezbar.native.podcasts"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        _payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            if !COMMANDS.contains(&command) {
                return Err("Unknown Apple Podcasts command".into());
            }
            if !installed(ctx, "com.apple.podcasts").await? {
                return Err("Apple Podcasts is unavailable".into());
            }
            effect(ctx, "host.window.visibility", json!({"visible":false})).await?;
            automate(command).await?;
            Ok(sdk::no_view(""))
        })
    }
}

#[cfg(feature = "protocol-fixtures")]
async fn automate(command: &str) -> Result<(), String> {
    crate::record_effect(json!({"effect":"podcasts","command":command}))
}

#[cfg(not(feature = "protocol-fixtures"))]
async fn automate(command: &str) -> Result<(), String> {
    use std::time::Duration;
    let task = tokio::process::Command::new("/usr/bin/osascript")
        .args(["-e", include_str!("podcasts.applescript"), "--", command])
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .map_err(|_| "Apple Podcasts automation timed out")?
        .map_err(|_| "Could not start macOS automation")?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        if message.contains("Cannot locate the Podcasts playback controls") {
            return Err("Cannot locate the Podcasts playback controls. Play and Pause require the English Controls menu.".into());
        }
        return Err("Apple Podcasts automation failed. Check macOS Automation and Accessibility permissions and try again.".into());
    }
    Ok(())
}
