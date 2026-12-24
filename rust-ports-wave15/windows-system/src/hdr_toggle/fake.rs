//! Pretend monitors for the protocol tests.
use super::Monitor;
use crate::{fixture, kit};
use serde_json::{json, Value};

pub fn monitors() -> Result<Vec<Monitor>, String> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    Ok(kit::list(&fixture::read()?["monitors"])
        .iter()
        .map(|m| Monitor { id: text(&m["id"]), name: text(&m["name"]), enabled: m["enabled"] == true })
        .collect())
}

pub fn set(id: &str, on: bool) -> Result<(), String> {
    fixture::act(json!({"hdr": id, "on": on}), |world| {
        let stuck = world["stuck"] == true;
        for monitor in world["monitors"].as_array_mut().into_iter().flatten() {
            if monitor["id"] == id && !stuck {
                monitor["enabled"] = json!(on);
            }
        }
    })
}
