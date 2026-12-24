//! A pretend computer for the protocol tests: one JSON file that the test writes, the
//! extension reads, and every action changes. Compiled only with `fixture-network`.
use serde_json::{json, Value};
use std::path::PathBuf;

fn path() -> Result<PathBuf, String> {
    std::env::var_os("TEZBAR_SYSTEM_FIXTURE")
        .map(PathBuf::from)
        .ok_or_else(|| "This test build has no synthetic computer".into())
}

pub fn read() -> Result<Value, String> {
    let bytes = std::fs::read(path()?).map_err(|e| e.to_string())?;
    let world: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    match world["fail"].as_str() {
        Some(reason) => Err(reason.into()),
        None => Ok(world),
    }
}

/// Applies an action and logs it, so a test can prove it happened once, or not at all.
pub fn act(entry: Value, change: impl FnOnce(&mut Value)) -> Result<(), String> {
    let mut world = read()?;
    change(&mut world);
    match world["log"].as_array_mut() {
        Some(log) => log.push(entry),
        None => world["log"] = json!([entry]),
    }
    std::fs::write(path()?, world.to_string()).map_err(|e| e.to_string())
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
