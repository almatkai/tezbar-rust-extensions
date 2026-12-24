//! A pretend Recycle Bin for the protocol tests: files of the test's own folder disappear.
use crate::fixture;
use serde_json::json;
use std::path::Path;

pub fn trash(path: &Path) -> Result<(), String> {
    fixture::act(json!({"trash": path.to_string_lossy()}), |_| {})?;
    std::fs::remove_file(path).map_err(|e| e.to_string())
}
