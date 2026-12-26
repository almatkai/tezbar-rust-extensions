//! Made-up ports and programs for the protocol tests. Nothing here can end a real program.
//! The file `system.json` in the test's own home folder describes them and records what was ended.
use super::{Listener, Program};
use crate::kit::{self, Fault};
use serde_json::{json, Value};
use std::collections::HashMap;

fn read() -> Result<Value, Fault> {
    let raw = std::fs::read(crate::places::home().join("system.json")).map_err(|_| Fault::titled("Could Not Read the Ports", "The test has no system.json"))?;
    serde_json::from_slice(&raw).map_err(|_| "The test's system.json is damaged".into())
}

fn program(raw: &Value) -> Program {
    let word = |name: &str| kit::text(raw, name).to_owned();
    Program { name: word("name"), started: word("started"), command: word("command"), folder: word("folder"), guard: raw["guard"].as_str().map(str::to_owned) }
}

pub async fn listeners() -> Result<Vec<Listener>, Fault> {
    let read_one = |raw: &Value| {
        let distro = raw["distro"].as_str().map(str::to_owned);
        Some(Listener { port: u16::try_from(raw["port"].as_u64()?).ok()?, pid: u32::try_from(raw["pid"].as_u64()?).ok()?, program: distro.as_ref().map(|_| program(raw)), distro })
    };
    Ok(kit::array(&read()?["listeners"]).iter().filter_map(read_one).collect())
}

pub async fn programs(pids: Vec<u32>) -> HashMap<u32, Program> {
    let system = read().unwrap_or_default();
    pids.into_iter().filter_map(|pid| Some((pid, system["programs"].get(pid.to_string()).map(program)?))).collect()
}

pub async fn end(pid: u32, started: &str, distro: Option<&str>) -> Result<(), Fault> {
    let mut system = read()?;
    if let Some(ended) = system["ended"].as_array_mut() {
        ended.push(json!([pid, started, distro]));
    }
    if let Some(listeners) = system["listeners"].as_array_mut() {
        listeners.retain(|one| one["pid"] != pid);
    }
    std::fs::write(crate::places::home().join("system.json"), system.to_string()).map_err(|error| error.to_string().into())
}
