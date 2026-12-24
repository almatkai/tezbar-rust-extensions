//! Typing into the window that was in front before Tezbar opened.
use serde_json::json;
use std::time::Duration;
use tezbar_extension_sdk::ExtensionContext;

#[derive(Debug, PartialEq)]
pub enum Step {
    Text(String),
    Tab,
}

pub async fn type_into_front_window(ctx: &ExtensionContext, steps: Vec<Step>) -> Result<(), String> {
    let hidden = ctx.host("host.window.visibility", json!({"visible": false})).await?;
    if hidden == false || hidden["ok"] == false {
        return Err("Tezbar could not hide its window, so nothing was typed".into());
    }
    // The system needs a moment to give the focus back.
    tokio::time::sleep(Duration::from_millis(300)).await;
    platform::run(ctx, steps).await
}

/// Tests must not press real keys. The steps are written to a file instead.
#[cfg(feature = "fixture-network")]
mod platform {
    use super::Step;
    use serde_json::json;
    use tezbar_extension_sdk::ExtensionContext;

    pub async fn run(ctx: &ExtensionContext, steps: Vec<Step>) -> Result<(), String> {
        let steps: Vec<String> = steps
            .into_iter()
            .map(|step| match step {
                Step::Text(text) => text,
                Step::Tab => "<tab>".into(),
            })
            .collect();
        let file = ctx.paths.data_dir.join("typed.json");
        tokio::fs::write(file, json!(steps).to_string()).await.map_err(|_| "Could not write the test file".into())
    }
}

#[cfg(all(windows, not(feature = "fixture-network")))]
mod platform {
    use super::Step;
    use std::{thread::sleep, time::Duration};
    use tezbar_extension_sdk::ExtensionContext;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_TAB,
    };

    fn key(virtual_key: u16, unit: u16, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: virtual_key, wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: 0 },
            },
        }
    }

    fn press(virtual_key: u16, unit: u16, flags: u32) -> Result<(), String> {
        let inputs = [key(virtual_key, unit, flags), key(virtual_key, unit, flags | KEYEVENTF_KEYUP)];
        // SAFETY: the pointer and count describe `inputs`, which lives through the call.
        let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
        match sent as usize == inputs.len() {
            true => Ok(()),
            false => Err("Windows blocked typing into that window. It may run as administrator.".into()),
        }
    }

    pub async fn run(_ctx: &ExtensionContext, steps: Vec<Step>) -> Result<(), String> {
        tokio::task::spawn_blocking(move || {
            for step in steps {
                match step {
                    Step::Tab => press(VK_TAB, 0, 0)?,
                    Step::Text(text) => {
                        for unit in text.encode_utf16() {
                            press(0, unit, KEYEVENTF_UNICODE)?;
                            sleep(Duration::from_millis(5));
                        }
                    }
                }
                sleep(Duration::from_millis(40));
            }
            Ok(())
        })
        .await
        .map_err(|_| "Typing was interrupted".to_owned())?
    }
}

#[cfg(all(target_os = "macos", not(feature = "fixture-network")))]
mod platform {
    use super::Step;
    use std::{process::Stdio, time::Duration};
    use tezbar_extension_sdk::ExtensionContext;

    pub async fn run(_ctx: &ExtensionContext, steps: Vec<Step>) -> Result<(), String> {
        let mut command = tokio::process::Command::new("/usr/bin/osascript");
        command.args(["-e", "on run steps", "-e", "tell application \"System Events\""]);
        command.args(["-e", "repeat with step in steps", "-e", "if (step as text) is \"\" then"]);
        command.args(["-e", "key code 48", "-e", "else", "-e", "keystroke (step as text)", "-e", "end if"]);
        command.args(["-e", "delay 0.05", "-e", "end repeat", "-e", "end tell", "-e", "end run"]);
        for step in &steps {
            command.arg(match step {
                Step::Text(text) => text.as_str(),
                Step::Tab => "",
            });
        }
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let status = tokio::time::timeout(Duration::from_secs(15), command.status())
            .await
            .map_err(|_| "Typing took too long")?
            .map_err(|_| "Could not start typing")?;
        match status.success() {
            true => Ok(()),
            false => Err("macOS did not allow typing. Give Tezbar the Accessibility permission in System Settings.".into()),
        }
    }
}
