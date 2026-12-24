//! Pretend readings for the protocol tests.
use super::{Battery, Network, Volume};
use crate::fixture;
use chrono::NaiveDateTime;
use serde::de::DeserializeOwned;

fn part<T: DeserializeOwned>(name: &str) -> Result<T, String> {
    let value = fixture::read()?[name].clone();
    match value["error"].as_str() {
        Some(reason) => Err(reason.into()),
        None => serde_json::from_value(value).map_err(|e| e.to_string()),
    }
}

pub fn network() -> Result<Network, String> {
    part("network")
}

pub fn volume() -> Result<Volume, String> {
    part("volume")
}

pub fn battery() -> Result<Battery, String> {
    part("battery")
}

pub fn now() -> Result<(NaiveDateTime, i64), String> {
    let now: NaiveDateTime = part::<String>("now")?.parse().map_err(|_| "Bad test time")?;
    Ok((now, now.and_utc().timestamp()))
}

pub fn zone() -> String {
    "UTC+05:00".into()
}
