//! Saved networks on macOS. The keychain asks the user before it gives out a password.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
use super::{Key, Network};
use crate::mac::run;
use tezbar_port_kit::tool;

/// The Wi-Fi device in `networksetup -listallhardwareports`.
pub fn interface(ports: &str) -> &str {
    ports
        .split("Hardware Port:")
        .find(|block| matches!(block.lines().next().map(str::trim), Some("Wi-Fi" | "AirPort")))
        .and_then(|block| block.lines().find_map(|line| line.trim().strip_prefix("Device:")))
        .map(str::trim)
        .filter(|device| !device.is_empty())
        .unwrap_or("en0")
}

/// The names below the heading. Each is indented by one tab.
pub fn saved(output: &str) -> Vec<String> {
    let mut names: Vec<String> = vec![];
    for line in output.lines().skip(1) {
        let name = line.strip_prefix('\t').unwrap_or(line);
        if !name.trim().is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.into());
        }
    }
    names
}

pub fn networks() -> Result<Vec<String>, String> {
    let tool = tool::system("/usr/sbin/networksetup");
    let ports = run(&tool, &["-listallhardwareports"], 10).unwrap_or_default();
    run(&tool, &["-listpreferredwirelessnetworks", interface(&ports)], 10).map(|text| saved(&text))
}

pub fn network(name: &str) -> Result<Network, String> {
    let arguments = ["find-generic-password", "-D", "AirPort network password", "-a", name, "-w"];
    let output = run(&tool::system("/usr/bin/security"), &arguments, 90)
        .map_err(|reason| format!("The keychain did not give out a password. {reason}"))?;
    let key = output.strip_suffix('\n').unwrap_or(&output);
    Ok(Network { security: "Saved in the keychain".into(), key: Key::Password(key.into()) })
}
