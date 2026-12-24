//! Tests only: a speaker that writes down what it would say and never makes a sound.
//! It "speaks" until it is stopped, or for one second when the text starts with "short".
use super::{Utterance, Voice};
use crate::fake::record;
use serde_json::json;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

static UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

pub fn voices() -> Result<Vec<Voice>, String> {
    if std::env::var_os("TEZBAR_W13_NO_SPEECH").is_some() {
        return Err("Windows speech is not available on this computer".into());
    }
    let voices = [("Test Irina", "ru_RU"), ("Test David", "en_US"), ("Test Hazel", "en_GB"), ("Test Hedda", "de_DE")];
    Ok(voices.map(|(name, language)| Voice { name: name.into(), language: language.into() }).to_vec())
}

pub fn start(what: Utterance) -> Result<(), String> {
    voices()?;
    record(json!({"say": what.text, "voice": what.voice, "rate": what.rate}));
    let length = if what.text.starts_with("short") { 1 } else { 60 };
    *UNTIL.lock().map_err(|_| "poisoned")? = Some(Instant::now() + Duration::from_secs(length));
    Ok(())
}

pub fn stop() -> Result<(), String> {
    if speaking() {
        record(json!({"say": "stopped"}));
    }
    *UNTIL.lock().map_err(|_| "poisoned")? = None;
    Ok(())
}

pub fn speaking() -> bool {
    UNTIL.lock().is_ok_and(|until| until.is_some_and(|until| Instant::now() < until))
}