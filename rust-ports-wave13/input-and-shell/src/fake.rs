//! Tests only: stands in for the speaker, terminal windows and the keyboard. Every effect
//! becomes one line of the file named by `TEZBAR_W13_FAKE_LOG`.
use serde_json::Value;
use std::io::Write;

pub fn record(event: Value) {
    let Some(path) = std::env::var_os("TEZBAR_W13_FAKE_LOG") else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{event}");
    }
}