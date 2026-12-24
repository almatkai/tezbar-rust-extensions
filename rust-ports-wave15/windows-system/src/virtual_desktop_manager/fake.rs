//! Pretend desktops, one pretend window and a pretend background program for the protocol tests.
use crate::fixture;
use serde_json::{json, Value};
use std::path::Path;

pub struct Desktops;
pub struct Window;

fn number(value: &Value) -> u32 {
    value.as_u64().unwrap_or(0) as u32
}

impl Desktops {
    pub fn open() -> Result<Self, String> {
        fixture::read().map(|_| Self)
    }

    pub fn count(&self) -> Result<u32, String> {
        Ok(number(&fixture::read()?["desktops"]))
    }

    pub fn current(&self) -> Result<u32, String> {
        Ok(number(&fixture::read()?["current"]))
    }

    pub fn switch(&self, to: u32) -> Result<(), String> {
        fixture::act(json!({"switch": to}), |world| world["current"] = json!(to))
    }

    pub fn create(&self) -> Result<(), String> {
        fixture::act(json!("create"), |world| world["desktops"] = json!(number(&world["desktops"]) + 1))
    }

    pub fn remove_current(&self) -> Result<(), String> {
        let current = self.current()?;
        fixture::act(json!({"remove": current}), |world| {
            world["desktops"] = json!(number(&world["desktops"]) - 1);
            world["current"] = json!(current.saturating_sub(1).max(1));
        })
    }

    pub fn active_window(&self) -> Result<Window, String> {
        match fixture::read()?["window"].is_object() {
            true => Ok(Window),
            false => Err("No window is active".into()),
        }
    }

    pub fn move_window(&self, _window: &Window, to: u32) -> Result<(), String> {
        fixture::act(json!({"move": to}), |world| world["window"]["desktop"] = json!(to))
    }

    pub fn focus(&self, _window: &Window) {
        let _ = fixture::act(json!("focus"), |_| {});
    }

    pub fn pinned(&self, _window: &Window, app: bool) -> Result<bool, String> {
        Ok(fixture::read()?["window"][if app { "appPinned" } else { "pinned" }] == true)
    }

    pub fn set_pinned(&self, _window: &Window, app: bool, on: bool) -> Result<(), String> {
        let key = if app { "appPinned" } else { "pinned" };
        fixture::act(json!({key: on}), |world| world["window"][key] = json!(on))
    }
}

pub fn running() -> bool {
    fixture::read().is_ok_and(|world| world["running"] == true)
}

pub fn stop() -> Result<bool, String> {
    if !running() {
        return Ok(false);
    }
    fixture::act(json!("stop"), |world| world["running"] = json!(false))?;
    Ok(true)
}

pub fn start(_folder: &Path, keys: &[(String, String)]) -> Result<Vec<String>, String> {
    stop()?;
    fixture::act(json!({"start": keys}), |world| world["running"] = json!(true))?;
    let taken = fixture::read()?["taken"].clone();
    Ok(keys.iter().filter(|(_, keys)| taken == **keys).map(|(id, _)| id.clone()).collect())
}
