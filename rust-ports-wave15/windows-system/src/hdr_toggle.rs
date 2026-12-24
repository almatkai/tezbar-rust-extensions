//! HDR Toggle: high dynamic range on or off for one monitor at a time.
use crate::kit::{self, MAIN_KEY};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

#[cfg(feature = "fixture-network")]
#[path = "hdr_toggle/fake.rs"]
mod system;
#[cfg(not(feature = "fixture-network"))]
#[path = "hdr_toggle/windows.rs"]
mod system;

const SLOTS: [&str; 4] = ["1", "2", "3", "4"];
const STORE: &str = "slots";

/// One connected monitor that can show HDR.
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// The device path. It stays the same after a restart.
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

fn state_word(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn slot_of(slots: &Value, id: &str) -> Option<&'static str> {
    SLOTS.into_iter().find(|slot| slots[slot]["id"] == id)
}

/// Gives a monitor a slot. A monitor is in one slot at most.
fn assign(slots: &mut Value, slot: &str, id: &str, name: &str) {
    if let Some(all) = slots.as_object_mut() {
        all.retain(|_, taken| taken["id"] != id);
        all.insert(slot.to_owned(), json!({"id": id, "name": name}));
    }
}

/// Switches one monitor and reports what Windows then says about it.
async fn toggle(id: String) -> Result<String, String> {
    kit::blocking(move || {
        let find = || Ok::<_, String>(system::monitors()?.into_iter().find(|m| m.id == id));
        let monitor = find()?.ok_or("That monitor is not connected")?;
        system::set(&monitor.id, !monitor.enabled)?;
        match find()? {
            Some(now) if now.enabled != monitor.enabled => {
                Ok(format!("{}: HDR {}", now.name, state_word(now.enabled)))
            }
            _ => Err(format!("Windows did not change HDR on {}", monitor.name)),
        }
    })
    .await
}

async fn toggle_slot(ctx: &ExtensionContext, slot: &str) -> CoreResult {
    let slots = sdk::read_store(ctx, STORE).await?;
    let Some(id) = slots[slot]["id"].as_str() else {
        return Err(format!("Shortcut {slot} has no monitor yet. Open Toggle HDR and assign one."));
    };
    let name = ui::text(&slots[slot], "name");
    match toggle(id.to_owned()).await {
        Err(reason) if reason == "That monitor is not connected" => {
            Err(format!("{name}, the monitor of Shortcut {slot}, is not connected or cannot show HDR"))
        }
        outcome => Ok(sdk::no_view(&outcome?)),
    }
}

fn row(view: &mut View, monitor: &Monitor, slots: &Value) -> Value {
    let taken = slot_of(slots, &monitor.id);
    let place = json!({"id": monitor.id, "name": monitor.name});
    let title = if monitor.enabled { "Turn HDR Off" } else { "Turn HDR On" };
    let mut ids = vec![view.action(title, "toggle", place.clone())];
    for slot in SLOTS.into_iter().filter(|slot| Some(*slot) != taken) {
        let id = view.action(&format!("Assign to Shortcut {slot}"), "assign", json!({"slot": slot, "monitor": place}));
        kit::shortcut(view, &id, &[MAIN_KEY], slot);
        ids.push(id);
    }
    if let Some(slot) = taken {
        ids.push(view.action(&format!("Remove from Shortcut {slot}"), "remove", slot));
    }
    let refresh = view.action("Refresh", "refresh", Value::Null);
    kit::shortcut(view, &refresh, &[MAIN_KEY], "r");
    ids.push(refresh);
    let subtitle = taken.map(|slot| format!("Shortcut {slot}")).unwrap_or_default();
    let accessory = format!("HDR {}", state_word(monitor.enabled));
    let mut item = ui::list_item(&monitor.id, &monitor.name, &subtitle, Some(&accessory), ids);
    let colour = if monitor.enabled { "green" } else { "#8E8E93" };
    item["props"]["icon"] = json!({"source": "Circle", "tintColor": colour});
    item
}

async fn show(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let slots = sdk::read_store(ctx, STORE).await?;
    let mut view = View::default();
    let children = match kit::blocking(system::monitors).await {
        Ok(monitors) if !monitors.is_empty() => {
            let rows = monitors.iter().map(|monitor| row(&mut view, monitor, &slots)).collect();
            vec![ui::section("Monitors with HDR", rows)]
        }
        other => {
            let again = view.action("Refresh", "refresh", Value::Null);
            let (title, words) = match other {
                Ok(_) => (
                    "No HDR monitor found",
                    "Connect a monitor that supports HDR and turn it on. Laptop displays often do HDR only for video, which cannot be switched here.".to_owned(),
                ),
                Err(reason) => ("The monitors could not be read", reason),
            };
            vec![ui::empty("List.EmptyView", title, &words, &[again])]
        }
    };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search monitors"}), children);
    Ok(view.finish(state, "Toggle HDR", root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if let Some(slot) = command.strip_prefix("toggle-hdr-") {
        return match op {
            "extension:run-command" => toggle_slot(ctx, slot).await,
            _ => Ok(sdk::unchanged()),
        };
    }
    let (verb, data) = match op {
        "extension:run-command" => return show(ctx, state).await,
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    let outcome = match verb.as_str() {
        "toggle" => toggle(ui::text(&data, "id").to_owned()).await,
        "assign" => {
            let (slot, monitor) = (ui::text(&data, "slot").to_owned(), data["monitor"].clone());
            let done = format!("{} is now Shortcut {slot}", ui::text(&monitor, "name"));
            sdk::update_store(ctx, STORE, move |slots| {
                assign(slots, &slot, ui::text(&monitor, "id"), ui::text(&monitor, "name"));
                Ok(())
            })
            .await?;
            Ok(done)
        }
        "remove" => {
            let slot = kit::word(&data);
            let done = format!("Shortcut {slot} is free");
            sdk::update_store(ctx, STORE, move |slots| {
                if let Some(all) = slots.as_object_mut() {
                    all.remove(&slot);
                }
                Ok(())
            })
            .await?;
            Ok(done)
        }
        _ => return show(ctx, state).await,
    };
    Ok(kit::with_notice(show(ctx, state).await?, outcome))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monitor_keeps_one_slot() {
        let mut slots = json!({});
        assign(&mut slots, "1", "a", "Экран 🙂");
        assign(&mut slots, "3", "b", "B");
        assign(&mut slots, "2", "a", "Экран 🙂");
        assert_eq!(slot_of(&slots, "a"), Some("2"));
        assert!(slots["1"].is_null());
        assign(&mut slots, "3", "a", "A");
        assert_eq!((slot_of(&slots, "a"), slot_of(&slots, "b")), (Some("3"), None));
    }
}
