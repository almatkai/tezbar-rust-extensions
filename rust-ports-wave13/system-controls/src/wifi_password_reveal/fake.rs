//! Synthetic saved networks, described by WLAN profile documents.
use super::{parse_profile, Network};
use crate::fixture::{act, list, read, text};
use serde_json::json;

pub fn networks() -> Result<Vec<String>, String> {
    Ok(list(&read()?["networks"]).iter().map(|n| text(&n["name"])).collect())
}

pub fn network(name: &str) -> Result<Network, String> {
    let world = read()?;
    let found = list(&world["networks"])
        .iter()
        .find(|n| n["name"] == name)
        .ok_or("This network is no longer saved")?;
    act(json!({"readKey": name}), |_| ())?;
    parse_profile(&text(&found["xml"]))
}
