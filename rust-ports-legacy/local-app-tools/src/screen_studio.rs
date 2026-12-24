use crate::*;

pub const COMMANDS: &[&str] = &[
    "record-display",
    "record-window",
    "record-area",
    "finish-recording",
    "cancel-recording",
    "restart-recording",
    "toggle-recording-area-cover",
    "toggle-recording-controls",
    "open-projects-folder",
    "open-settings",
    "copy-and-zip-project",
];

pub async fn handle(ctx: &ExtensionContext, command: &str, operation: &str) -> CoreResult {
    if operation != RUN {
        return Ok(sdk::unchanged());
    }
    open(ctx, &format!("screen-studio://{command}")).await?;
    Ok(sdk::no_view("Request sent to Screen Studio"))
}
