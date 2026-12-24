//! Synthetic disks.
use super::Volume;
use crate::fixture::{act, list, read, text};
use serde_json::json;

pub fn volumes() -> Result<Vec<Volume>, String> {
    Ok(list(&read()?["volumes"])
        .iter()
        .map(|v| Volume {
            mount: text(&v["mount"]),
            label: text(&v["label"]),
            identity: text(&v["identity"]),
            disks: list(&v["disks"]).iter().filter_map(|n| n.as_u64()).collect(),
            external: v["external"] == true,
            system: v["system"] == true,
        })
        .collect())
}

pub fn eject(volume: &Volume) -> Result<(), String> {
    if let Some(reason) = read()?["veto"].as_str() {
        return Err(reason.into());
    }
    let gone: Vec<u64> = volume.disks.iter().copied().collect();
    act(json!({"eject": volume.mount}), |world| {
        if let Some(all) = world["volumes"].as_array_mut() {
            all.retain(|v| !list(&v["disks"]).iter().any(|d| d.as_u64().is_some_and(|d| gone.contains(&d))));
        }
    })
}
