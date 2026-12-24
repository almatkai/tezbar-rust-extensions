//! Pretend processes for the protocol tests. `readings` are given out one after the other.
use super::Reading;
use crate::{fixture, kit};
use serde_json::json;

pub fn read() -> Result<Reading, String> {
    let world = fixture::read()?;
    let turn = world["turn"].as_u64().unwrap_or(0);
    let all = kit::list(&world["readings"]);
    let reading = all.get(turn as usize).or(all.last()).cloned().ok_or("No readings")?;
    fixture::act(json!({"read": turn}), |world| world["turn"] = json!(turn + 1))?;
    serde_json::from_value(reading).map_err(|e| e.to_string())
}

pub fn stop(pid: u32, started: u64) -> Result<bool, String> {
    let world = fixture::read()?;
    if world["critical"] == pid {
        return Err("The system needs this process".into());
    }
    let gone = kit::list(&world["gone"]).iter().any(|other| *other == pid);
    if !gone {
        fixture::act(json!({"stop": pid, "started": started}), |_| {})?;
    }
    Ok(!gone)
}
