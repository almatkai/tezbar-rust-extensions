//! PowerToys Tool Runner: opens a PowerToys tool by signalling the event it waits for.
//!
//! PowerToys creates an event only for tools that are turned on, so a missing event means
//! that the tool is off, or that PowerToys is still starting.
use crate::shared::{blocking, flag, hide_window};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

#[cfg(feature = "fixture-network")]
#[path = "powertoys_tool_runner/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "powertoys_tool_runner/windows.rs"]
mod system;

const POLL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Launch {
    /// The name of the event below `Local\`.
    Event(&'static str),
    /// A page of PowerToys Settings.
    Settings(&'static str),
}

/// The tool's name in PowerToys Settings, and how to open it.
fn tool(command: &str) -> Option<(&'static str, Launch)> {
    use Launch::{Event, Settings};
    Some(match command {
        "color-picker" => ("Color Picker", Event("ShowColorPickerEvent-8c46be2a-3e05-4186-b56b-4ae986ef2525")),
        "measure-tool" => ("Screen Ruler", Event("MeasureToolEvent-3d46745f-09b3-4671-a577-236be7abd199")),
        "shortcut-guide" => ("Shortcut Guide", Event("ShortcutGuide-TriggerEvent-d4275ad3-2531-4d19-9252-c0becbd9b496")),
        "always-on-top" => ("Always On Top", Event("AlwaysOnTopPinEvent-892e0aa2-cfa8-4cc4-b196-ddeb32314ce8")),
        "extract-text" => ("Text Extractor", Event("PowerOCREvent-dc864e06-e1af-4ecc-9078-f98bee745e3a")),
        "fancy-zones" => ("FancyZones", Event("FancyZones-ToggleEditorEvent-1e174338-06a3-472b-874d-073b21c62f14")),
        "hosts-editor" => ("Hosts File Editor", Event("Hosts-ShowHostsEvent-5a0c0aae-5ff5-40f5-95c2-20e37ed671f0")),
        "registry-preview" => ("Registry Preview", Event("RegistryPreviewEvent-4C559468-F75A-4E7F-BC4F-9C9688316687")),
        "workspaces" => ("Workspaces", Event("Workspaces-LaunchEditorEvent-a55ff427-cf62-4994-a2cd-9f72139296bf")),
        "crop-and-lock-reparent" => ("Crop And Lock", Event("PowerToysCropAndLockReparentEvent-6060860a-76a1-44e8-8d0e-6355785e9c36")),
        "crop-and-lock-thumbnail" => ("Crop And Lock", Event("PowerToysCropAndLockThumbnailEvent-1637be50-da72-46b2-9220-b32b206b2434")),
        "environment-variables" => (
            "Environment Variables",
            Event("PowerToysEnvironmentVariables-ShowEnvironmentVariablesEvent-1021f616-e951-4d64-b231-a8f972159978"),
        ),
        "light-switch" => ("Light Switch", Event("PowerToys-LightSwitch-ToggleEvent-d8dc2f29-8c94-4ca1-8c5f-3e2b1e3c4f5a")),
        "keyboard-manager" => ("Keyboard Manager", Event("PowerToysOpenNewKeyboardManagerEvent-9c1d2e3f-4b5a-6c7d-8e9f-0a1b2c3d4e5f")),
        "awake" => ("Awake", Settings("Awake")),
        _ => return None,
    })
}

async fn installed() -> Result<PathBuf, String> {
    blocking(|| {
        system::program()?.ok_or_else(|| {
            "PowerToys is not installed. Get it from the Microsoft Store or https://aka.ms/installpowertoys".into()
        })
    })
    .await
}

/// Checks `ready` until it says yes or `attempts` have passed.
async fn wait(attempts: u32, ready: fn(&str) -> Result<bool, String>, about: &'static str) -> Result<bool, String> {
    for attempt in 0..attempts {
        if attempt > 0 {
            tokio::time::sleep(POLL).await;
        }
        if blocking(move || ready(about)).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Makes sure PowerToys runs. Returns whether it had to be started.
async fn ensure_running(ctx: &ExtensionContext, may_start: bool) -> Result<bool, String> {
    if blocking(system::running).await? {
        return Ok(false);
    }
    if !may_start {
        return Err("PowerToys is not running. Start it, or turn on Auto-start PowerToys in this extension's settings.".into());
    }
    let program = installed().await?;
    // Tezbar starts it: a child of this extension would end together with the extension.
    let target = program.to_string_lossy().into_owned();
    ui::checked(
        ctx.host("host.shell.open", json!({"target": target})).await?,
        "Tezbar could not start PowerToys",
    )?;
    if !wait(80, |_| system::running(), "").await? {
        return Err("PowerToys did not start in time. Start it yourself and try again.".into());
    }
    Ok(true)
}

async fn launch(ctx: &ExtensionContext, name: &str, how: Launch, may_start: bool) -> Result<(), String> {
    let just_started = ensure_running(ctx, may_start).await?;
    match how {
        Launch::Settings(page) => {
            let program = installed().await?;
            hide_window(ctx).await?;
            blocking(move || system::open_settings(&program, page)).await
        }
        Launch::Event(event) => {
            let attempts = if just_started { 80 } else { 6 };
            if !wait(attempts, system::has_event, event).await? {
                return Err(format!("{name} is not ready. Turn it on in PowerToys Settings and try again."));
            }
            // Tools such as Always On Top act on the window in front, so Tezbar steps aside
            // first and gives the previous window a moment to come back.
            hide_window(ctx).await?;
            tokio::time::sleep(POLL).await;
            blocking(move || system::signal(event)).await
        }
    }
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
    let (name, how) = tool(command).ok_or("Unknown PowerToys tool")?;
    launch(ctx, name, how, flag(payload, "autoStartPowerToys", true)).await?;
    Ok(sdk::no_view(&match how {
        Launch::Event(_) => format!("Opened {name}"),
        Launch::Settings(_) => format!("Opened {name} settings"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::wide;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    #[test]
    fn every_tool_has_its_own_event() {
        let commands = crate::port("powertoys-tool-runner").unwrap().commands;
        let launches: Vec<_> = commands.iter().map(|c| tool(c).unwrap().1).collect();
        assert_eq!(launches.len(), 15);
        for (index, launch) in launches.iter().enumerate() {
            assert!(!launches[..index].contains(launch), "{launch:?}");
        }
    }

    /// Uses an event of its own, never one that PowerToys listens to.
    #[test]
    fn signalling_sets_exactly_the_named_event() {
        let name = format!("TezbarPortTest-{}", std::process::id());
        assert_eq!(system::has_event(&name), Ok(false));
        assert!(system::signal(&name).is_err());
        let full = wide(&format!("Local\\{name}"));
        // SAFETY: a NUL-terminated name; `Handle` owns the result.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, full.as_ptr()) };
        let event = crate::win::Handle::new(event).unwrap();
        assert_eq!(system::has_event(&name), Ok(true));
        // SAFETY: a live event handle.
        assert_ne!(unsafe { WaitForSingleObject(event.raw(), 0) }, 0, "checking must not signal");
        system::signal(&name).unwrap();
        // SAFETY: as above.
        assert_eq!(unsafe { WaitForSingleObject(event.raw(), 0) }, 0);
    }

    #[test]
    fn windows_can_be_asked_about_powertoys() {
        system::running().unwrap();
        if let Some(program) = system::program().unwrap() {
            assert!(program.is_file());
        }
    }
}
