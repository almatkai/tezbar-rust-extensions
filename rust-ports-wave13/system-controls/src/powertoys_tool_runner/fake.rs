//! A synthetic PowerToys. Nothing here can start or signal the real one.
use crate::fixture::{act, list, read};
use serde_json::json;
use std::path::{Path, PathBuf};

pub fn running() -> Result<bool, String> {
    Ok(read()?["running"] == true)
}

pub fn program() -> Result<Option<PathBuf>, String> {
    Ok(read()?["program"].as_str().map(PathBuf::from))
}

pub fn has_event(event: &str) -> Result<bool, String> {
    Ok(list(&read()?["events"]).iter().any(|e| e == event))
}

pub fn signal(event: &str) -> Result<(), String> {
    act(json!({"signal": event}), |_| ())
}

pub fn open_settings(program: &Path, page: &str) -> Result<(), String> {
    act(json!({"settings": page, "program": program.to_string_lossy()}), |_| ())
}
