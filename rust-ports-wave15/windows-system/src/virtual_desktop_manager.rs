//! Virtual Desktop Manager: Windows desktops by command, and by shortcuts that a small background
//! program listens for.
use crate::kit;
use serde_json::{json, Value};
use std::time::Duration;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[path = "virtual_desktop_manager/actions.rs"]
mod actions;
#[cfg(not(feature = "fixture-network"))]
#[path = "virtual_desktop_manager/daemon.rs"]
mod daemon;
#[path = "virtual_desktop_manager/hotkeys.rs"]
mod hotkeys;
#[cfg(feature = "fixture-network")]
#[path = "virtual_desktop_manager/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "virtual_desktop_manager/windows.rs"]
mod system;

use actions::Act;
#[cfg(not(feature = "fixture-network"))]
pub use daemon::{run as daemon, FLAG as DAEMON};

const STORE: &str = "keybindings";

/// The shortcuts that are switched on, as (id, keys).
fn active(store: &Value) -> Vec<(String, String)> {
    hotkeys::all()
        .map(|binding| (binding.id.to_owned(), hotkeys::current(store, binding).to_owned()))
        .filter(|(_, keys)| hotkeys::parse(keys).is_ok())
        .collect()
}

/// Starts the background program, or starts it again with the current shortcuts.
async fn start(ctx: &ExtensionContext) -> Result<String, String> {
    let keys = active(&sdk::read_store(ctx, STORE).await?);
    if keys.is_empty() {
        return Err("Every shortcut is switched off. Set one with Edit Keybindings first.".into());
    }
    let folder = ctx.paths.data_dir.join("daemon");
    let count = keys.len();
    let failed = kit::blocking(move || system::start(&folder, &keys)).await?;
    if failed.is_empty() {
        return Ok(format!("{count} shortcuts are active"));
    }
    let names: Vec<&str> = failed.iter().filter_map(|id| hotkeys::find(id)).map(|binding| binding.label).collect();
    Ok(format!("{} shortcuts are active. Another program uses the keys of: {}", count - failed.len(), names.join(", ")))
}

async fn act(ctx: &ExtensionContext, act: Act) -> CoreResult {
    if act == Act::Remove {
        let words = "Its windows move to the desktop beside it.";
        if !kit::confirm(ctx, "Remove the current desktop?", words, "Remove").await? {
            return Ok(sdk::no_view(""));
        }
    }
    if !matches!(act, Act::Current | Act::Count) {
        // The window that was active before Tezbar opened becomes active again.
        kit::hide_window(ctx).await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(sdk::no_view(&kit::blocking(move || actions::perform(act)).await?))
}

fn groups() -> Vec<&'static str> {
    let mut groups: Vec<&str> = hotkeys::all().map(|binding| binding.group).collect();
    groups.dedup();
    groups
}

async fn overview(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let running = kit::blocking(|| Ok(system::running())).await?;
    let mut text = vec!["# Keyboard Shortcuts".to_owned()];
    text.push(match running {
        true => "The shortcuts are active.".into(),
        false => "The shortcuts are not active. Start them with Run Keybindings Daemon.".into(),
    });
    let mut plain = vec![];
    for group in groups() {
        text.push(format!("## {}", ui::escape_markdown(group)));
        let lines: Vec<String> = hotkeys::all()
            .filter(|binding| binding.group == group)
            .map(|binding| {
                let keys = match hotkeys::shown(hotkeys::current(&store, binding)) {
                    off if off.is_empty() => "Off".to_owned(),
                    keys => keys,
                };
                plain.push(format!("{}: {keys}", binding.label));
                format!("- **{}** — {}", ui::escape_markdown(&keys), ui::escape_markdown(binding.label))
            })
            .collect();
        text.push(lines.join("\n"));
    }
    let mut view = View::default();
    let switch = view.action(if running { "Stop Shortcuts" } else { "Start Shortcuts" }, "switch", running);
    let copy = view.action("Copy as Text", "copy", plain.join("\n"));
    let refresh = view.action("Refresh", "refresh", Value::Null);
    let props = json!({"markdown": text.join("\n\n"), "actionIds": [switch, copy, refresh]});
    Ok(view.finish(state, "Keyboard Shortcuts", ui::node("Detail", props, vec![])))
}

async fn editor(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let store = sdk::read_store(ctx, STORE).await?;
    let mut view = View::default();
    let sections = groups()
        .into_iter()
        .map(|group| {
            let rows = hotkeys::all().filter(|binding| binding.group == group).map(|binding| {
                let current = hotkeys::current(&store, binding);
                let own = current != binding.keys;
                let mut ids = vec![view.action("Change Shortcut", "edit", binding.id)];
                if own {
                    ids.push(view.action("Reset to Default", "reset", binding.id));
                }
                if !current.is_empty() {
                    ids.push(view.action("Turn Off", "off", binding.id));
                }
                let all = view.action("Reset All Shortcuts", "reset-all", Value::Null);
                kit::destructive(&mut view, &all);
                ids.push(all);
                let keys = hotkeys::shown(current);
                let keys = if keys.is_empty() { "Off" } else { &keys };
                ui::list_item(binding.id, binding.label, if own { "Changed" } else { "" }, Some(keys), ids)
            });
            let rows = rows.collect();
            ui::section(group, rows)
        })
        .collect();
    let props = json!({"searchBarPlaceholder": "Search shortcuts"});
    Ok(view.finish(state, "Edit Keybindings", ui::node("List", props, sections)))
}

fn form(state: &mut Value, binding: &hotkeys::Binding, current: &str) -> Value {
    let mut view = View::default();
    let save = view.submit("Save Shortcut", "save", binding.id);
    let props = json!({"actionIds": [save], "backActionId": view.callback("back", Value::Null)});
    let field = json!({
        "id": "keys", "title": "Shortcut", "placeholder": "Ctrl + Alt + F5", "defaultValue": current.trim_start_matches('$'),
    });
    let help = "Write the keys with a plus between them, such as Ctrl + Alt + F5 or Win + Numpad1. The short form \
                ^!f5 works as well: ^ is Ctrl, ! is Alt, + is Shift, # is Win. Leave it empty to turn the shortcut off.";
    let children = vec![
        ui::node("Form.Description", json!({"title": binding.label, "text": help}), vec![]),
        ui::node("Form.TextField", field, vec![]),
    ];
    view.finish(state, "Change Shortcut", ui::node("Form", props, children))
}

/// Saves one shortcut, unless another action has the same keys. `None` means the standard keys.
async fn save(ctx: &ExtensionContext, id: &str, keys: Option<String>) -> Result<String, String> {
    let binding = hotkeys::find(id).ok_or("That shortcut does not exist")?;
    let wanted = keys.as_deref().unwrap_or(binding.keys).trim().to_owned();
    let shown = match wanted.is_empty() {
        true => "off".to_owned(),
        false => {
            let parsed = hotkeys::parse(&wanted)?;
            if let Some(other) = hotkeys::taken(&sdk::read_store(ctx, STORE).await?, id, &parsed) {
                return Err(format!("{} is already used by {}", hotkeys::show(&parsed), other.label));
            }
            hotkeys::show(&parsed)
        }
    };
    sdk::update_store(ctx, STORE, move |store| {
        if let Some(all) = store.as_object_mut() {
            // The mark in front of the standard keys does not make them different.
            if hotkeys::parse(&wanted).ok() == hotkeys::parse(binding.keys).ok() {
                all.remove(binding.id);
            } else {
                all.insert(binding.id.into(), json!(wanted));
            }
        }
        Ok(())
    })
    .await?;
    Ok(format!("{}: {shown}", binding.label))
}

/// Lets a running background program use the new shortcuts.
async fn reload(ctx: &ExtensionContext, done: String) -> Result<String, String> {
    if !kit::blocking(|| Ok(system::running())).await? {
        return Ok(done);
    }
    start(ctx).await.map(|state| format!("{done}. {state}")).map_err(|reason| format!("{done}, but {reason}"))
}

async fn edit(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let id = kit::word(&data);
    let done = match verb.as_str() {
        "edit" => {
            let binding = hotkeys::find(&id).ok_or("That shortcut does not exist")?;
            let store = sdk::read_store(ctx, STORE).await?;
            return Ok(form(state, binding, hotkeys::current(&store, binding)));
        }
        // A refused form stays open with what was typed.
        "save" => save(ctx, &id, Some(kit::word(&payload["formValues"]["keys"]))).await?,
        "reset" => save(ctx, &id, None).await?,
        "off" => save(ctx, &id, Some(String::new())).await?,
        "reset-all" => {
            let words = "Your own shortcuts are replaced by the standard ones.";
            if !kit::confirm(ctx, "Reset all shortcuts?", words, "Reset").await? {
                return Ok(sdk::unchanged());
            }
            let clear = |store: &mut Value| {
                *store = json!({});
                Ok(())
            };
            sdk::update_store(ctx, STORE, clear).await?;
            "All shortcuts are standard again".to_owned()
        }
        _ => return editor(ctx, state).await,
    };
    let outcome = reload(ctx, done).await;
    Ok(kit::with_notice(editor(ctx, state).await?, outcome))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    op: &str,
    payload: &Value,
    state: &mut Value,
) -> CoreResult {
    let opened = op == "extension:run-command";
    match command {
        "view-shortcuts" if opened => return overview(ctx, state).await,
        "edit-keybindings" if opened => return editor(ctx, state).await,
        "edit-keybindings" if op == "extension:invoke-action" => return edit(ctx, payload, state).await,
        "view-shortcuts" if op == "extension:invoke-action" => {
            let (verb, data) = ui::route(state, payload).unwrap_or_default();
            let outcome = match verb.as_str() {
                "copy" => return ui::copy_text(ctx, &kit::word(&data), "Copied the shortcuts").await,
                "switch" if data == true => {
                    kit::blocking(system::stop).await.map(|_| "The shortcuts are stopped".to_owned())
                }
                "switch" => start(ctx).await,
                _ => return overview(ctx, state).await,
            };
            return Ok(kit::with_notice(overview(ctx, state).await?, outcome));
        }
        _ if !opened => return Ok(sdk::unchanged()),
        "run-keybindings-daemon" => return Ok(sdk::no_view(&start(ctx).await?)),
        "stop-keybindings-daemon" => {
            let stopped = kit::blocking(system::stop).await?;
            return Ok(sdk::no_view(if stopped { "The shortcuts are stopped" } else { "The shortcuts were not running" }));
        }
        _ => {}
    }
    act(ctx, Act::of_command(command).ok_or(kit::UNKNOWN)?).await
}
