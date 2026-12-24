use super::{effect, row, text, toast, List, ACTION, REFRESH, RUN};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::{process::Command, time};

pub const COMMANDS: &[&str] = &[
    "manage-bluetooth-connections",
    "connect-device",
    "disconnect-device",
    "toggle-device",
    "refresh-device",
    "refresh-all",
    "connect-favorite-device-1",
    "connect-favorite-device-2",
    "connect-favorite-device-3",
    "disconnect-favorite-device-1",
    "disconnect-favorite-device-2",
    "disconnect-favorite-device-3",
    "toggle-favorite-device-1",
    "toggle-favorite-device-2",
    "toggle-favorite-device-3",
    "refresh-favorite-device-1",
    "refresh-favorite-device-2",
    "refresh-favorite-device-3",
    "view-mapped-devices",
];

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Device {
    name: String,
    mac_address: String,
    #[serde(rename = "type", default)]
    kind: String,
    connected: bool,
    #[serde(default = "controllable")]
    controllable: bool,
    #[serde(default)]
    battery: String,
}

fn controllable() -> bool {
    true
}

fn mac(value: &str) -> Option<String> {
    let address = value.trim().replace('-', ":").to_ascii_uppercase();
    (address.len() == 17
        && address.split(':').count() == 6
        && address
            .split(':')
            .all(|part| part.len() == 2 && part.bytes().all(|c| c.is_ascii_hexdigit())))
    .then_some(address)
}

async fn output(mut cmd: Command, seconds: u64) -> Result<String, String> {
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let output = time::timeout(
        Duration::from_secs(seconds),
        cmd.kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| "Bluetooth backend timed out")?
    .map_err(|err| format!("Could not start Bluetooth backend: {err}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Bluetooth backend failed: {}",
            detail.trim().chars().take(700).collect::<String>()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

struct Backend<'a> {
    ctx: &'a ExtensionContext,
    prefs: &'a Value,
}

impl Backend<'_> {
    fn windows(&self) -> bool {
        self.ctx.platform.contains("windows")
    }

    fn blueutil(&self) -> Result<PathBuf, String> {
        let configured = text(self.prefs, "blueutilDirectory");
        let candidates = if configured.is_empty() {
            vec![
                PathBuf::from("/opt/homebrew/bin/blueutil"),
                PathBuf::from("/usr/local/bin/blueutil"),
            ]
        } else {
            let folder = PathBuf::from(configured);
            if !folder.is_absolute() {
                return Err("Blueutil directory must be absolute".into());
            }
            vec![folder.join("blueutil")]
        };
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| "Install blueutil or select the AppleScript backend".into())
    }

    async fn windows_call(&self, action: &str, address: Option<&str>) -> CoreResult {
        let system_root =
            std::env::var_os("SystemRoot").ok_or("Windows system directory is unavailable")?;
        let mut cmd = Command::new(
            PathBuf::from(system_root).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        );
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(self.ctx.paths.package_dir.join("resources/bluetooth.ps1"))
        .args(["-Action", action]);
        if let Some(address) = address {
            cmd.args(["-MacAddress", address]);
        }
        let raw = output(cmd, 48).await?;
        serde_json::from_str(raw.trim().trim_start_matches('\u{feff}'))
            .map_err(|err| err.to_string())
    }

    async fn list(&self) -> Result<Vec<Device>, String> {
        let mut devices: Vec<Device> = if self.windows() {
            let raw = self.windows_call("List", None).await?;
            let items = if raw.is_object() { json!([raw]) } else { raw };
            serde_json::from_value(items).map_err(|err| err.to_string())?
        } else if text(self.prefs, "bluetoothBackend") == "blueutil" {
            let mut cmd = Command::new(self.blueutil()?);
            cmd.args(["--paired", "--format", "json"]);
            let items: Vec<Value> =
                serde_json::from_str(&output(cmd, 15).await?).map_err(|err| err.to_string())?;
            items
                .iter()
                .map(|item| Device {
                    name: text(item, "name").into(),
                    mac_address: text(item, "address").into(),
                    kind: "Bluetooth".into(),
                    connected: item["connected"] == true || item["connected"] == 1,
                    controllable: true,
                    battery: String::new(),
                })
                .collect()
        } else {
            let mut cmd = Command::new("/usr/sbin/system_profiler");
            cmd.args(["-json", "SPBluetoothDataType"]);
            let data: Value =
                serde_json::from_str(&output(cmd, 20).await?).map_err(|err| err.to_string())?;
            profiler_devices(&data)
        };
        devices.retain_mut(|device| {
            let Some(address) = mac(&device.mac_address) else {
                return false;
            };
            device.mac_address = address;
            if device.name.is_empty() {
                device.name.clone_from(&device.mac_address);
            }
            true
        });
        devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(devices)
    }

    async fn change(&self, operation: &str, device: &Device) -> Result<(), String> {
        let address = mac(&device.mac_address).ok_or("Invalid Bluetooth address")?;
        if !device.controllable {
            return Err(format!(
                "{} does not expose connection controls on this system",
                device.name
            ));
        }
        let connect = operation == "connect";
        if self.windows() {
            let action = if connect { "Connect" } else { "Disconnect" };
            if self.windows_call(action, Some(&address)).await?["success"] != true {
                return Err(format!("Could not {operation} {}", device.name));
            }
        } else if text(self.prefs, "bluetoothBackend") == "blueutil" {
            let mut cmd = Command::new(self.blueutil()?);
            let (action, wait) = if connect {
                ("--connect", "--wait-connect")
            } else {
                ("--disconnect", "--wait-disconnect")
            };
            cmd.args([action, &address, wait, &address, "5"]);
            output(cmd, 20).await?;
        } else {
            let handler = if connect {
                "connectDevice"
            } else {
                "disconnectDevice"
            };
            let read_script = |name| {
                std::fs::read_to_string(
                    self.ctx
                        .paths
                        .package_dir
                        .join(format!("resources/{name}.applescript")),
                )
                .map_err(|err| err.to_string())
            };
            let address = address.replace(':', "-");
            let script = format!(
                "use framework \"IOBluetooth\"\nuse scripting additions\n{}\n{}\nreturn {handler}(getFirstMatchingDevice(\"{address}\"))",
                read_script("getFirstMatchingDevice")?, read_script(handler)?
            );
            let mut cmd = Command::new("/usr/bin/osascript");
            cmd.args(["-e", &script]);
            if output(cmd, 25).await?.trim() != "0" {
                return Err(format!("Could not {operation} {}", device.name));
            }
        }
        Ok(())
    }

    async fn refresh_all(&self) -> Result<String, String> {
        if self.windows() {
            if self.windows_call("RefreshAll", None).await?["success"] != true {
                return Err("Windows could not refresh Bluetooth".into());
            }
        } else if text(self.prefs, "bluetoothBackend") == "blueutil" {
            let path = self.blueutil()?;
            let mut cmd = Command::new(&path);
            cmd.args(["-p", "0"]);
            output(cmd, 15).await?;
            // Keep the paired power-on call together when the SDK cancels a session.
            tokio::spawn(async move {
                time::sleep(Duration::from_secs(1)).await;
                let mut cmd = Command::new(path);
                cmd.args(["-p", "1"]);
                output(cmd, 15).await
            })
            .await
            .map_err(|err| err.to_string())??;
        } else {
            return Err(
                "Select blueutil in preferences to refresh the macOS Bluetooth radio".into(),
            );
        }
        Ok("Refreshed Bluetooth".into())
    }
}

fn profiler_devices(data: &Value) -> Vec<Device> {
    let mut devices = Vec::new();
    for controller in data["SPBluetoothDataType"].as_array().into_iter().flatten() {
        for (key, connected) in [("device_connected", true), ("device_not_connected", false)] {
            for item in controller[key].as_array().into_iter().flatten() {
                for (name, device) in item.as_object().into_iter().flatten() {
                    devices.push(Device {
                        name: name.clone(),
                        mac_address: text(device, "device_address").into(),
                        kind: text(device, "device_minorType").into(),
                        connected,
                        controllable: true,
                        battery: text(device, "device_batteryLevelMain").into(),
                    });
                }
            }
        }
    }
    devices
}

fn find_device<'a>(
    devices: &'a [Device],
    target: &str,
    prefs: &Value,
) -> Result<&'a Device, String> {
    let address = mac(target);
    let target = target.trim().to_lowercase();
    if target.is_empty() {
        return Err("Enter a device name or configure the favorite in preferences".into());
    }
    let threshold = prefs["fuzzyRatio"]
        .as_str()
        .unwrap_or("98")
        .parse::<f64>()
        .ok()
        .filter(|score| (0.0..=100.0).contains(score))
        .ok_or("Fuzzy ratio must be 0–100")?
        / 100.0;
    let mut matches: Vec<_> = devices
        .iter()
        .filter_map(|device| {
            let score = if let Some(address) = &address {
                if &device.mac_address != address {
                    return None;
                }
                1.0
            } else {
                strsim::normalized_levenshtein(&target, &device.name.to_lowercase())
            };
            (score >= threshold).then_some((score, device))
        })
        .collect();
    matches.sort_by(|a, b| b.0.total_cmp(&a.0));
    match matches.as_slice() {
        [] => Err("Bluetooth device was not found".into()),
        [first, second, ..] if first.0 == second.0 => {
            Err("Several devices match. Use the Bluetooth address".into())
        }
        [first, ..] => Ok(first.1),
    }
}

async fn perform(
    backend: &Backend<'_>,
    operation: &str,
    device: &Device,
) -> Result<String, String> {
    let operation = match (operation, device.connected) {
        ("toggle", true) => "disconnect",
        ("toggle", false) => "connect",
        (operation, _) => operation,
    };
    if operation == "refresh" {
        if device.connected
            && backend.change("disconnect", device).await.is_ok()
            && !backend.windows()
        {
            time::sleep(Duration::from_secs(2)).await;
        }
        backend.change("connect", device).await?;
        return Ok(format!("Refreshed {}", device.name));
    }
    if (operation == "connect") != device.connected {
        backend.change(operation, device).await?;
    }
    let label = if operation == "connect" {
        "Connected"
    } else {
        "Disconnected"
    };
    Ok(format!("{label} {}", device.name))
}

async fn quick(backend: &Backend<'_>, command: &str, payload: &Value) -> Result<String, String> {
    if command == "refresh-all" {
        return backend.refresh_all().await;
    }
    let (operation, target) =
        if let Some((operation, number)) = command.split_once("-favorite-device-") {
            (
                operation,
                text(backend.prefs, &format!("favoriteDevice{number}")),
            )
        } else {
            (
                command.trim_end_matches("-device"),
                text(&payload["argumentValues"], "nameOrMacAddress"),
            )
        };
    let devices = backend.list().await?;
    let device = find_device(&devices, target, backend.prefs)?;
    perform(backend, operation, device).await
}

fn manage_view(state: &mut Value) -> CoreResult {
    let mut view = List::default();
    let refresh = view.action("Reload Device List", "Action", json!({"op":"reload"}));
    let settings = view.action(
        "Open Extension Preferences",
        "Action",
        json!({"op":"settings"}),
    );
    let mut children = Vec::new();
    let query = text(state, "query").to_lowercase();
    let stored: Vec<Device> = serde_json::from_value(state["devices"].clone()).unwrap_or_default();
    for device in stored {
        if !device.name.to_lowercase().contains(&query)
            && !device.mac_address.to_lowercase().contains(&query)
        {
            continue;
        }
        let copy = view.action(
            "Copy Bluetooth Address",
            "Action.CopyToClipboard",
            json!({"op":"copy","address":device.mac_address}),
        );
        let mut actions = vec![copy, refresh.clone(), settings.clone()];
        if device.controllable {
            let (operation, title) = if device.connected {
                ("disconnect", "Disconnect")
            } else {
                ("connect", "Connect")
            };
            let primary = view.action(
                title,
                "Action",
                json!({"op":operation,"address":device.mac_address}),
            );
            let reconnect = view.action(
                "Refresh Device",
                "Action",
                json!({"op":"refresh","address":device.mac_address}),
            );
            actions.splice(..0, [primary, reconnect]);
        }
        let status = if device.connected {
            "Connected"
        } else {
            "Disconnected"
        };
        let description = [status, &device.kind, &device.battery]
            .into_iter()
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        children.push(row(
            &device.mac_address,
            &device.name,
            &description,
            actions,
        ));
    }
    if children.is_empty() {
        let detail = text(state, "backendError");
        let title = if detail.is_empty() {
            "No Matching Devices"
        } else {
            "Bluetooth Unavailable"
        };
        children.push(row("reload", title, detail, vec![refresh, settings]));
    }
    Ok(view.finish(state, "Manage Bluetooth Connections", children))
}

fn mapped_view(state: &mut Value, operation: &str) -> CoreResult {
    if operation == ACTION {
        state["mockConnected"] = json!(state["mockConnected"] != true);
    }
    let mapped: Vec<String> =
        serde_json::from_str(include_str!("../toothpick/mapped-devices.json"))
            .map_err(|err| err.to_string())?;
    let mut view = List::default();
    let toggle = view.action("Toggle Preview Connection", "Action", json!("toggle"));
    let status = if state["mockConnected"] == true {
        "Connected preview"
    } else {
        "Disconnected preview"
    };
    let query = text(state, "query").to_lowercase();
    let mut children = vec![row(
        "toggle",
        "Toggle Preview Connection",
        status,
        vec![toggle.clone()],
    )];
    children.extend(
        mapped
            .iter()
            .filter(|name| name.to_lowercase().contains(&query))
            .enumerate()
            .map(|(index, name)| row(index, name, status, vec![toggle.clone()])),
    );
    Ok(view.finish(state, "View Mapped Devices", children))
}

pub async fn handle(
    ctx: &ExtensionContext,
    command: &str,
    operation: &str,
    payload: &Value,
    state: &mut Value,
    route: Value,
) -> CoreResult {
    if command == "view-mapped-devices" {
        return mapped_view(state, operation);
    }
    let prefs = state["prefs"].clone();
    let backend = Backend { ctx, prefs: &prefs };
    if command != "manage-bluetooth-connections" {
        return if operation == RUN {
            Ok(toast(
                json!({"mode":"no-view"}),
                quick(&backend, command, payload).await,
            ))
        } else {
            Ok(sdk::unchanged())
        };
    }
    let action = text(&route, "op");
    let result = match action {
        "settings" => {
            effect(
                ctx,
                "host.settings.open",
                json!({"extensionId":"com.tezbar.native.toothpick"}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        "copy" => {
            effect(
                ctx,
                "host.clipboard.write",
                json!({"text":route["address"]}),
            )
            .await?;
            return Ok(sdk::unchanged());
        }
        "connect" | "disconnect" | "refresh" => Some(
            async {
                let devices = backend.list().await?;
                let device = find_device(&devices, text(&route, "address"), &prefs)?;
                perform(&backend, action, device).await
            }
            .await,
        ),
        _ => None,
    };
    if matches!(operation, RUN | REFRESH | ACTION) {
        match backend.list().await {
            Ok(devices) => {
                state["devices"] = json!(devices);
                state["backendError"] = Value::Null;
            }
            Err(error) => {
                state["devices"] = json!([]);
                state["backendError"] = json!(error);
            }
        }
    }
    let view = manage_view(state)?;
    Ok(match result {
        Some(result) => toast(view, result),
        None => view,
    })
}
