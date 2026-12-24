#[cfg(feature = "protocol-fixtures")]
use serde_json::{json, Value};

#[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
async fn script(language: &str, source: &str, args: &[&str]) -> Result<String, String> {
    use std::{process::Stdio, time::Duration};
    let output = tokio::process::Command::new("/usr/bin/osascript")
        .args(["-l", language, "-e", source, "--"])
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(15), output)
        .await
        .map_err(|_| "macOS automation timed out")?
        .map_err(|_| "Could not start macOS automation")?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        if error.contains("KEYBOARD_UNAVAILABLE") {
            return Err("Keyboard backlight is unsupported or the Keyboard Brightness menu bar slider is unavailable".into());
        }
        if error.contains("KEYBOARD_WRITE_FAILED") {
            return Err("macOS did not apply the requested keyboard brightness".into());
        }
        return Err("macOS automation failed. Check the app, active desktop, and macOS Automation or Accessibility access.".into());
    }
    String::from_utf8(output.stdout).map_err(|_| "Invalid macOS automation response".into())
}

pub async fn recording(kind: &str) -> Result<(), String> {
    #[cfg(feature = "protocol-fixtures")]
    return record_effect(json!({"effect":"quicktime","kind":kind}));
    #[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
    return script(
        "AppleScript",
        include_str!("quicktime.applescript"),
        &[kind],
    )
    .await
    .map(|_| ());
    #[cfg(all(not(target_os = "macos"), not(feature = "protocol-fixtures")))]
    {
        let _ = kind;
        Err("QuickTime Player requires macOS".into())
    }
}

pub async fn keyboard(target: Option<u8>) -> Result<u8, String> {
    #[cfg(feature = "protocol-fixtures")]
    {
        let path =
            std::env::var_os("TEZBAR_DEVICE_LEVEL").ok_or("Synthetic brightness path required")?;
        let current = std::fs::read_to_string(&path)
            .ok().and_then(|value| value.trim().parse::<u8>().ok()).filter(|value| *value <= 100)
            .ok_or("Keyboard backlight is unsupported or the Keyboard Brightness menu bar slider is unavailable")?;
        if let Some(target) = target {
            std::fs::write(path, target.to_string())
                .map_err(|_| "Cannot write synthetic brightness")?;
            record_effect(json!({"effect":"keyboard","percent":target}))?;
        }
        Ok(target.unwrap_or(current))
    }
    #[cfg(all(target_os = "macos", not(feature = "protocol-fixtures")))]
    {
        let value = target
            .map(|value| value.to_string())
            .unwrap_or_else(|| "read".into());
        let reply = script("JavaScript", include_str!("keyboard.js"), &[&value]).await?;
        reply
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|value| *value <= 100)
            .ok_or_else(|| "Invalid keyboard brightness response".into())
    }
    #[cfg(all(not(target_os = "macos"), not(feature = "protocol-fixtures")))]
    {
        let _ = target;
        Err("Keyboard backlight control requires supported macOS hardware".into())
    }
}

#[cfg(feature = "protocol-fixtures")]
fn record_effect(value: Value) -> Result<(), String> {
    use std::io::Write;
    let path = std::env::var_os("TEZBAR_DEVICE_EFFECTS").ok_or("Synthetic effect path required")?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| "Cannot write synthetic effect")?;
    writeln!(file, "{value}").map_err(|_| "Cannot write synthetic effect".into())
}
