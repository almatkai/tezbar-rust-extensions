//! Pretend players for the protocol tests.
use super::{Control, Session};
use crate::fixture;
use serde_json::{json, Value};

pub fn sessions() -> Result<Vec<Session>, String> {
    serde_json::from_value(fixture::read()?["sessions"].clone()).map_err(|e| e.to_string())
}

pub fn control(id: &str, control: Control) -> Result<(), String> {
    fixture::act(json!({"control": control, "session": id}), |world| {
        for session in world["sessions"].as_array_mut().into_iter().flatten().filter(|s| s["id"] == id) {
            match control {
                Control::Play => session["playing"] = json!(true),
                Control::Pause => session["playing"] = json!(false),
                Control::Next => session["title"] = json!("Next song"),
                Control::Previous => session["title"] = json!("Previous song"),
            }
        }
    })
}

pub fn change_volume(change: i32) -> Result<u32, String> {
    let level = fixture::read()?["volume"].as_i64().ok_or("This computer has no sound output")?;
    let level = (level + i64::from(change)).clamp(0, 100);
    fixture::act(json!({"volume": level}), |world: &mut Value| world["volume"] = json!(level))?;
    Ok(level as u32)
}

pub fn reveal(app: &str) -> Result<(), String> {
    fixture::act(json!({"reveal": app}), |_| {})
}
