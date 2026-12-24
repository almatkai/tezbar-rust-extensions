use crate::{desktop, hide, installed, RUN};
use serde_json::Value;
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

const COMMANDS: &[&str] = &[
    "start-movie-recording",
    "start-screen-recording",
    "start-audio-recording",
];

pub struct QuickTime;

pub fn worker() -> QuickTime {
    QuickTime
}

impl Extension for QuickTime {
    fn id(&self) -> &'static str {
        "com.tezbar.native.quicktime"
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
            let kind = match command {
                "start-movie-recording" => "movie",
                "start-screen-recording" => "screen",
                "start-audio-recording" => "audio",
                _ => return Err("Unknown QuickTime command".into()),
            };
            if !installed(ctx, "com.apple.QuickTimePlayerX").await? {
                return Err("QuickTime Player is unavailable".into());
            }
            hide(ctx).await?;
            desktop::recording(kind).await?;
            Ok(sdk::no_view("Recording request sent to QuickTime Player"))
        })
    }
}
