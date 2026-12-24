use crate::{confirm, effect, text, RUN};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::{process::Command, sync::Mutex};

const COMMANDS: &[&str] = &[
    "start-timer",
    "pause-timer",
    "skip-session",
    "start-next-break",
    "hide-timer",
    "show-timer",
    "reset-timer",
    "quit-flow",
    "start-next-focus",
    "start-previous",
    "set-session-title",
];

#[derive(Default)]
pub struct Flow {
    operation: Mutex<()>,
}

impl Extension for Flow {
    fn id(&self) -> &'static str {
        "com.tezbar.native.flow"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            COMMANDS
        } else {
            &[]
        }
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        name: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if operation != RUN {
                return Ok(sdk::unchanged());
            }
            let _operation = self.operation.lock().await;
            let apps = effect(ctx, "host.apps.list", json!({})).await?;
            if !apps.as_array().is_some_and(|apps| {
                apps.iter()
                    .any(|app| text(app, "bundleId").eq_ignore_ascii_case("design.yugen.Flow"))
            }) {
                return Err(
                    "Flow is not installed. Download it from https://flowapp.info/download".into(),
                );
            }
            let title = text(&payload["argumentValues"], "title");
            let message = match name {
                "start-timer" => {
                    let title = if title.trim().is_empty() {
                        text(&payload["preferences"], "defaultTitle").trim()
                    } else {
                        title.trim()
                    };
                    run(&["start"], (!title.is_empty()).then_some(title), None).await?;
                    if title.is_empty() {
                        "Timer started".into()
                    } else {
                        format!("Timer started · {title}")
                    }
                }
                "set-session-title" => {
                    run(&[], Some(title), None).await?;
                    if title.is_empty() {
                        "Session title reset".into()
                    } else {
                        format!("Session title set to: {title}")
                    }
                }
                "pause-timer" => scripted(&["stop"], "Timer paused").await?,
                "skip-session" => scripted(&["skip"], "Session skipped").await?,
                "show-timer" => scripted(&["show"], "Timer shown").await?,
                "hide-timer" => scripted(&["hide"], "Timer hidden").await?,
                "reset-timer" => scripted(&["reset", "start"], "Timer reset").await?,
                "quit-flow" => scripted(&["quit"], "Flow closed").await?,
                "start-previous" => {
                    scripted(&["previous", "start"], "Previous session started").await?
                }
                "start-next-focus" | "start-next-break" => {
                    let want_focus = name == "start-next-focus";
                    let current = run(&["getPhase"], None, None).await?;
                    let phase = current.trim();
                    let in_focus = match phase {
                        "Flow" => true,
                        "Break" | "Long Break" => false,
                        _ => return Err("Flow returned an unknown timer phase".into()),
                    };
                    let commands: &[&str] = if in_focus == want_focus {
                        let (title, message) = if want_focus {
                            (
                                "Currently in focus phase",
                                "Skip the next break and start a new focus session?",
                            )
                        } else {
                            (
                                "Currently in break phase",
                                "Skip the next focus session and start a new break?",
                            )
                        };
                        if !confirm(ctx, title, message, "Skip and Start").await? {
                            return Ok(sdk::no_view("Current session kept"));
                        }
                        &["skip", "skip", "start"]
                    } else {
                        &["skip", "start"]
                    };
                    run(commands, None, Some(phase)).await?;
                    if want_focus {
                        "Focus started".into()
                    } else {
                        "Break started".into()
                    }
                }
                _ => return Err("Unknown Flow command".into()),
            };
            Ok(sdk::no_view(&message))
        })
    }
}

async fn scripted(commands: &[&str], message: &str) -> Result<String, String> {
    run(commands, None, None).await?;
    Ok(message.into())
}

async fn run(
    commands: &[&str],
    title: Option<&str>,
    expected_phase: Option<&str>,
) -> Result<String, String> {
    let title = title.map(|title| title.replace(['\r', '\n'], " "));
    if title
        .as_ref()
        .is_some_and(|s| s.len() > 4096 || s.contains('\0'))
    {
        return Err("Invalid Flow session title".into());
    }
    let mut script = String::from(
        "on run argv\nwith timeout of 10 seconds\ntell application id \"design.yugen.Flow\"\n",
    );
    if expected_phase.is_some() {
        script.push_str(
            "considering case\n\
             if (getPhase) is not (item 1 of argv) then error \"Flow timer phase changed. Retry this command.\"\n\
             end considering\n",
        );
    }
    if title.is_some() {
        script.push_str("setTitle to (item 1 of argv)\n");
    }
    for command in commands {
        if *command == "getPhase" {
            script.push_str("return ");
        }
        script.push_str(command);
        script.push('\n');
    }
    script.push_str("end tell\nend timeout\nend run");
    #[cfg(not(feature = "protocol-fixtures"))]
    let program = PathBuf::from("/usr/bin/osascript");
    #[cfg(feature = "protocol-fixtures")]
    let program = std::env::var_os("TEZBAR_FLOW_FIXTURE")
        .map(PathBuf::from)
        .ok_or("Flow fixture is required for this build")?;
    let mut command = Command::new(program);
    command.args(["-e", &script, "--"]).kill_on_drop(true);
    command.args(expected_phase).args(title);
    let output = tokio::time::timeout(Duration::from_secs(14), command.output())
        .await
        .map_err(|_| "Flow did not respond")?
        .map_err(|error| format!("Could not run Flow automation: {error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(if error.contains("-1743") {
            "Allow Tezbar to control Flow in macOS Privacy & Security → Automation".into()
        } else {
            format!(
                "Flow automation failed: {}",
                crate::tray::clean(error.trim(), 500)
            )
        });
    }
    String::from_utf8(output.stdout).map_err(|_| "Flow returned invalid text".into())
}
