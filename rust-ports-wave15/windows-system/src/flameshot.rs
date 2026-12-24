//! Flameshot: starts the Flameshot screenshot program and hands over the picture it saved.
use crate::{kit, launch};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const DEFAULT_PROGRAM: &str = if cfg!(windows) {
    r"C:\Program Files\Flameshot\bin\flameshot-cli.exe"
} else {
    "/Applications/Flameshot.app/Contents/MacOS/flameshot"
};
/// The longest wait before a picture, in milliseconds.
const LONGEST: f64 = 60_000.0;
const NOTICE: &str = "countdown";

struct Order {
    program: PathBuf,
    arguments: Vec<String>,
    folder: PathBuf,
    delay: Duration,
    countdown: bool,
    copy: bool,
    /// The picture stays on the screen, so the program has to go on running.
    pin: bool,
}

fn delay(argument: &Value, preference: &Value) -> Result<Duration, String> {
    let typed = kit::word(argument);
    if !typed.is_empty() && typed.parse::<f64>().is_err() {
        return Err("The delay is a number of milliseconds, such as 3000".into());
    }
    let chosen = Some(kit::number(argument, 0.0, 0.0, LONGEST)).filter(|ms| *ms > 0.0);
    let ms = chosen.unwrap_or_else(|| kit::number(preference, 0.0, 0.0, LONGEST));
    Ok(Duration::from_millis(ms as u64))
}

fn order(command: &str, payload: &Value) -> Result<Order, String> {
    let program = match kit::preference(payload, "cliPath") {
        empty if empty.is_empty() => DEFAULT_PROGRAM.to_owned(),
        path => path,
    };
    let folder = kit::preference(payload, "screenshotsFolder");
    if folder.is_empty() {
        return Err("Choose a Screenshots Folder in the Flameshot settings".into());
    }
    if !Path::new(&folder).is_dir() {
        return Err(format!("The Screenshots Folder does not exist: {folder}"));
    }
    if !Path::new(&program).is_file() {
        return Err(format!("Flameshot was not found at {program}. Install it, or set CLI Path in the settings."));
    }
    let selection = command == "capture-selection";
    let copy = command != "capture-all-screens" && kit::flag(payload, "copyToClipboard", true);
    let pin = selection && (payload["argumentValues"]["pin"] == "yes" || kit::flag(payload, "pin", false));
    let mut arguments: Vec<&str> = match command {
        "capture-screen" => vec!["screen", "-n", "0"],
        "capture-selection" => vec!["gui"],
        "capture-all-screens" => vec!["full"],
        _ => return Err(kit::UNKNOWN.into()),
    };
    arguments.extend(["-p", &folder]);
    if selection && kit::flag(payload, "acceptOnSelect", false) {
        arguments.push("-s");
    }
    if pin {
        arguments.push("--pin");
        if copy {
            // Nobody waits for a pinned picture, so Flameshot has to copy it itself.
            arguments.push("-c");
        }
    }
    let arguments = arguments.into_iter().map(str::to_owned).collect();
    Ok(Order {
        program: program.into(),
        arguments,
        folder: folder.into(),
        delay: delay(&payload["argumentValues"]["delay"], &payload["preferences"]["delay"])?,
        countdown: kit::flag(payload, "countdown", true),
        copy,
        pin,
    })
}

/// The file named in "… Capture saved as C:/Users/me/one.png".
fn saved_path(output: &str) -> Option<PathBuf> {
    let line = output.lines().find(|line| line.contains(" as "))?;
    let path = line.split_once("saved as ").or_else(|| line.split_once(" as "))?.1.trim().trim_matches(['"', '\'']);
    let path = if cfg!(windows) { path.replace('/', "\\") } else { path.to_owned() };
    Some(PathBuf::from(path)).filter(|path| path.is_file())
}

/// The newest picture in the folder that is not older than `start`. Flameshot speaks many
/// languages, so its message cannot always be read.
fn newest(folder: &Path, start: SystemTime) -> Option<PathBuf> {
    let pictures = std::fs::read_dir(folder).ok()?.flatten().filter_map(|entry| {
        let path = entry.path();
        let kind = path.extension()?.to_str()?.to_lowercase();
        let time = entry.metadata().ok()?.modified().ok()?;
        (["png", "jpg", "jpeg", "bmp", "webp"].contains(&kind.as_str()) && time >= start).then_some((time, path))
    });
    pictures.max().map(|(_, path)| path)
}

/// Waits before the picture. The notice is gone before it is taken.
async fn wait(ctx: &ExtensionContext, order: &Order) -> Result<(), String> {
    let pause = Duration::from_millis(700);
    if order.countdown && order.delay >= Duration::from_secs(1) {
        let seconds = order.delay.as_secs_f64();
        let unit = if seconds == 1.0 { "second" } else { "seconds" };
        let text = json!({"id": NOTICE, "title": "Flameshot", "body": format!("Screenshot in {seconds} {unit}")});
        // Without the permission to show notices the picture is still taken.
        let shown = ctx.host("host.notifications.show", text).await.is_ok();
        tokio::time::sleep(order.delay - pause).await;
        if shown {
            let _ = ctx.host("host.notifications.remove", json!({"id": NOTICE})).await;
        }
        tokio::time::sleep(pause).await;
    } else {
        // A moment for Tezbar's own window to disappear.
        tokio::time::sleep(order.delay.max(Duration::from_millis(250))).await;
    }
    Ok(())
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    _state: &mut Value,
) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let order = order(command, payload)?;
    kit::hide_window(ctx).await?;
    wait(ctx, &order).await?;
    if order.pin {
        let (program, arguments) = (order.program, order.arguments);
        kit::blocking(move || launch::detached(&program, &arguments)).await?;
        return Ok(sdk::no_view(""));
    }
    // Some file systems keep time in steps of two seconds.
    let start = SystemTime::now() - Duration::from_secs(2);
    let selection = command == "capture-selection";
    let limit = Duration::from_secs(if selection { 220 } else { 45 });
    let done = launch::finish(&order.program, &order.arguments, limit).await?;
    let folder = order.folder;
    let output = done.output;
    let (path, output) = kit::blocking(move || {
        let path = saved_path(&output).or_else(|| if done.success { newest(&folder, start) } else { None });
        Ok((path, output))
    })
    .await?;
    let Some(path) = path else {
        if selection {
            // The person pressed Escape.
            return Ok(sdk::no_view(""));
        }
        let reason = output.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("it gave no reason");
        return Err(format!("Flameshot did not save a picture: {}", tezbar_port_kit::ui::clean_line(reason, 300)));
    };
    if order.copy {
        ctx.host("host.clipboard.writeFiles", json!({"paths": [path.to_string_lossy()]})).await?;
    }
    Ok(sdk::no_view(match command {
        "capture-screen" => "Captured the screen",
        "capture-selection" => "Captured the selection",
        _ => "Captured all screens",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_argument_goes_before_the_setting() {
        let ms = |argument: Value, preference: Value| delay(&argument, &preference).map(|d| d.as_millis());
        assert_eq!(ms(json!("1500"), json!("3000")), Ok(1500));
        assert_eq!(ms(json!(""), json!("3000")), Ok(3000));
        assert_eq!(ms(json!("0"), json!("0")), Ok(0));
        assert_eq!(ms(json!("999999999"), json!("0")), Ok(60_000));
        assert_eq!(ms(json!("-5"), json!("bad")), Ok(0));
        assert!(ms(json!("скоро"), json!("0")).is_err());
    }

    #[test]
    fn the_saved_file_is_found() {
        let folder = tempfile::tempdir().unwrap();
        let picture = folder.path().join("Снимок as 🙂.png");
        std::fs::write(&picture, b"x").unwrap();
        let shown = picture.to_string_lossy().replace('\\', "/");
        assert_eq!(saved_path(&format!("flameshot: info: Capture saved as {shown}\n")), Some(picture.clone()));
        assert_eq!(saved_path("flameshot: info: Capture saved as /nowhere/none.png"), None);
        assert_eq!(saved_path("Screenshot aborted."), None);
        let now = SystemTime::now();
        assert_eq!(newest(folder.path(), now - Duration::from_secs(60)), Some(picture));
        assert_eq!(newest(folder.path(), now + Duration::from_secs(60)), None);
    }
}
