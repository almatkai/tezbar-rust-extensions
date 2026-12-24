use crate::{app_installed, hide, text, RUN};
use serde_json::Value;
use std::ffi::OsStr;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const BUNDLE_ID: &str = "cc.ffitch.shottr";
const ROUTES: &[(&str, &str)] = &[
    ("sso", "ocr"),
    ("ssc", "load/clipboard"),
    ("ssf", "load/file"),
    ("ssw", "grab/repeat"),
    ("ssrg", "grab/window"),
    ("sss", "grab/scrolling"),
    ("sssr", "grab/delayed"),
    ("ssds", "grab/delayed"),
    ("ssap", "grab/append"),
    ("ssfs", "grab/fullscreen"),
    ("sstr", "show"),
    ("ssst", "settings"),
    ("ssu", "uploads"),
    ("ssa", "grab/area"),
];

pub const COMMANDS: &[&str] = &[
    "sso", "ssc", "ssf", "ssw", "ssrg", "sss", "sssr", "ssds", "ssap", "ssfs", "sstr", "ssst",
    "ssu", "ssa",
];

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
) -> CoreResult {
    if operation != RUN {
        return Ok(sdk::unchanged());
    }
    let url = command_url(command, text(&payload["argumentValues"], "delay"))?;
    if !app_installed(ctx, BUNDLE_ID, None).await? {
        return Err("Install Shottr from https://shottr.cc to use this command".into());
    }
    if payload["preferences"]["closeMainWindow"] != false {
        hide(ctx).await?;
    }
    dispatch(ctx, &url).await?;
    Ok(sdk::no_view(""))
}

#[cfg(not(feature = "fixture-desktop"))]
async fn dispatch(_: &ExtensionContext, url: &str) -> Result<(), String> {
    run_system(
        "/usr/bin/open",
        &[
            "-g".as_ref(),
            "-b".as_ref(),
            BUNDLE_ID.as_ref(),
            url.as_ref(),
        ],
    )
    .await
}

#[cfg(feature = "fixture-desktop")]
async fn dispatch(ctx: &ExtensionContext, url: &str) -> Result<(), String> {
    crate::checked(
        sdk::open(ctx, url).await?,
        "The Shottr fixture rejected the URL",
    )
    .map(|_| ())
}

fn command_url(command: &str, delay: &str) -> Result<String, String> {
    let path = ROUTES
        .iter()
        .find(|(id, _)| *id == command)
        .map(|(_, path)| *path)
        .ok_or("Unknown Shottr command")?;
    if command != "ssds" {
        return Ok(format!("shottr://{path}"));
    }
    let delay = delay.trim();
    let seconds = if delay.is_empty() {
        3
    } else {
        if delay.len() > 5 || !delay.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("Enter a delay from 0 to 86400 seconds".into());
        }
        delay
            .parse::<u32>()
            .ok()
            .filter(|value| *value <= 86400)
            .ok_or("Enter a delay from 0 to 86400 seconds")?
    };
    Ok(format!("shottr://{path}?t={seconds}"))
}

pub async fn run_system(program: &str, args: &[&OsStr]) -> Result<(), String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program} failed: {}", error.trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_delays_and_preserves_pinned_routes() {
        assert_eq!(ROUTES.len(), COMMANDS.len());
        for &id in COMMANDS {
            assert!(command_url(id, "").unwrap().starts_with("shottr://"));
        }
        assert_eq!(
            command_url("ssds", "").unwrap(),
            "shottr://grab/delayed?t=3"
        );
        assert_eq!(
            command_url("ssds", "19").unwrap(),
            "shottr://grab/delayed?t=19"
        );
        assert_eq!(command_url("sssr", "").unwrap(), "shottr://grab/delayed");
        assert_eq!(command_url("ssw", "").unwrap(), "shottr://grab/repeat");
        assert!(command_url("ssds", "3;echo test").is_err());
        assert!(command_url("ssds", "86401").is_err());
        assert!(command_url("unknown", "").is_err());
    }
}
