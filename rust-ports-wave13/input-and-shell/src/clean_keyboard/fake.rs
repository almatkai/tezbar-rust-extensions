//! Tests only: a keyboard that is never touched. It reads made-up key events, one "down 85" or
//! "up 85" per line, from the file named by `TEZBAR_W13_FAKE_KEYS` once that file exists. The
//! lines "panic" and "hang" make the thread that holds the keyboard fail in that way.
use super::guard::{Lock, Ready};
use crate::fake::record;
use serde_json::json;
use std::{sync::Arc, time::Duration};

pub fn hold(lock: &Arc<Lock>, ready: &Ready) {
    if std::env::var_os("TEZBAR_W13_NO_HOOK").is_some() {
        let _ = ready.send(Err("Windows did not allow the keyboard to be locked".into()));
        return;
    }
    record(json!({"keyboard": "locked"}));
    let _ = ready.send(Ok(()));
    let script = std::env::var_os("TEZBAR_W13_FAKE_KEYS");
    let mut played = false;
    while !lock.over() {
        std::thread::sleep(Duration::from_millis(20));
        let text = script.as_ref().filter(|_| !played).and_then(|path| std::fs::read_to_string(path).ok());
        for line in text.iter().flat_map(|text| text.lines()) {
            played = true;
            match line {
                "panic" => panic!("asked for by the test"),
                "hang" => loop {
                    std::thread::sleep(Duration::from_millis(100));
                },
                _ => {}
            }
            if let Some((way, key)) = line.split_once(' ') {
                let swallowed = lock.swallow(key.parse().unwrap_or(0), way == "down");
                record(json!({"key": line, "swallowed": swallowed}));
            }
        }
    }
    record(json!({"keyboard": "free", "why": lock.ending().map(|why| format!("{why:?}"))}));
}

pub fn last_resort() {
    std::process::exit(1);
}