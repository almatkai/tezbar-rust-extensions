//! Synthetic ports and processes. Nothing here can stop a real process.
use super::{Process, Socket};
use crate::fixture::{act, list, read, text};
use serde_json::json;
use std::collections::HashMap;

pub fn sockets() -> Result<Vec<Socket>, String> {
    Ok(list(&read()?["sockets"])
        .iter()
        .map(|s| Socket {
            port: s["port"].as_u64().unwrap_or_default() as u16,
            udp: s["udp"] == true,
            address: text(&s["address"]),
            pid: s["pid"].as_u64().unwrap_or_default() as u32,
        })
        .collect())
}

pub fn processes() -> Result<HashMap<u32, Process>, String> {
    Ok(list(&read()?["processes"])
        .iter()
        .map(|p| {
            let process = Process {
                name: text(&p["name"]),
                started: p["started"].as_u64(),
                critical: p["critical"] == true,
            };
            (p["pid"].as_u64().unwrap_or_default() as u32, process)
        })
        .collect())
}

pub fn terminate(pid: u32, started: u64) -> Result<(), String> {
    act(json!({"terminate": pid, "started": started}), |world| {
        for key in ["sockets", "processes"] {
            if let Some(rows) = world[key].as_array_mut() {
                rows.retain(|row| row["pid"] != pid);
            }
        }
    })
}
