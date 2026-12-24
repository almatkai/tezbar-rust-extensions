#[cfg_attr(feature = "fixture", path = "system/fixture.rs")]
#[cfg_attr(
    all(not(feature = "fixture"), target_os = "macos"),
    path = "system/macos.rs"
)]
#[cfg_attr(all(not(feature = "fixture"), windows), path = "system/windows.rs")]
mod platform;

use crate::{acknowledged, before_effect, confirm, ACTION, REFRESH, RUN};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Deserialize, Serialize)]
struct Process {
    pid: u32,
    name: String,
    identity: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    hostname: String,
    processor: String,
    memory: String,
    serial: String,
    storage: String,
    os: String,
    version: String,
    kernel: String,
    network: Vec<[String; 2]>,
    processes: Vec<Process>,
}

pub struct SystemInformation;

impl Extension for SystemInformation {
    fn id(&self) -> &'static str {
        "com.tezbar.native.system-information"
    }
    fn version(&self) -> &'static str {
        crate::VERSION
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                RUN | REFRESH => {
                    let snapshot = tokio::task::spawn_blocking(platform::snapshot)
                        .await
                        .map_err(|error| error.to_string())??;
                    render(state, snapshot)
                }
                ACTION => invoke(ctx, state, payload).await,
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[derive(Default)]
struct View {
    actions: Vec<Value>,
    routes: Map<String, Value>,
}

impl View {
    fn action(&mut self, title: &str, route: Value) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("a{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let style = if route["verb"] == "quit" {
            "destructive"
        } else {
            "regular"
        };
        self.actions
            .push(json!({"kind":"Action","id":id,"title":title,"style":style}));
        self.routes.insert(id.clone(), route);
        id
    }

    fn copy_row(&mut self, title: &str, value: &str, label: &str) -> Value {
        let value = if value.is_empty() {
            "Not available"
        } else {
            value
        };
        let id = self.action(label, json!({"verb":"copy","value":value}));
        row(title, value, vec![id])
    }
}

fn row(title: &str, subtitle: &str, actions: Vec<String>) -> Value {
    json!({"type":"List.Item","props":{"title":title,"subtitle":subtitle,"actionIds":actions}})
}

fn section(title: &str, rows: Vec<Value>) -> Value {
    json!({"type":"List.Section","props":{"title":title},"children":rows})
}

fn render(state: &mut Value, snapshot: Snapshot) -> CoreResult {
    let windows = cfg!(windows);
    let mut view = View::default();
    let about = vec![
        view.copy_row("Hostname", &snapshot.hostname, "Copy Hostname"),
        view.copy_row(
            if windows { "Processor" } else { "Chip" },
            &snapshot.processor,
            "Copy Processor Model",
        ),
        view.copy_row("Memory", &snapshot.memory, "Copy Memory"),
        view.copy_row("Serial Number", &snapshot.serial, "Copy Serial Number"),
    ];
    let settings = view.action("Open Storage Settings", json!({"verb":"settings"}));
    let storage = row(
        if windows { "Storage" } else { "Macintosh HD" },
        &snapshot.storage,
        vec![settings],
    );
    let os_name = if windows { "Windows" } else { "macOS" };
    let os = if snapshot.os.is_empty() {
        os_name
    } else {
        &snapshot.os
    };
    let os_copy = view.action(
        "Copy OS Version",
        json!({"verb":"copy","value":format!("{} {}", os, snapshot.version)}),
    );
    let os_rows = vec![
        row(os, &snapshot.version, vec![os_copy]),
        view.copy_row(
            if windows {
                "Windows Kernel"
            } else {
                "Darwin Kernel"
            },
            &snapshot.kernel,
            "Copy Kernel Version",
        ),
    ];
    let network = snapshot
        .network
        .iter()
        .map(|[name, ip]| view.copy_row(name, ip, "Copy IP Address"))
        .collect();
    let processes = snapshot
        .processes
        .iter()
        .map(|process| {
            let mut actions = Vec::new();
            if process.identity.is_some() && process.pid > 1 && process.pid != std::process::id() {
                actions.push(view.action("Quit Process", json!({"verb":"quit","pid":process.pid})));
            }
            actions.push(view.action(
                "Copy Process Name",
                json!({"verb":"copy","value":process.name}),
            ));
            actions.push(view.action(
                "Copy PID",
                json!({"verb":"copy","value":process.pid.to_string()}),
            ));
            row(&process.name, &format!("PID: {}", process.pid), actions)
        })
        .collect();
    let sections = vec![
        section(
            if windows {
                "About This PC"
            } else {
                "About This Mac"
            },
            about,
        ),
        section("Storage", vec![storage]),
        section(os_name, os_rows),
        section("Network", network),
        section("Running Processes", processes),
    ];
    *state = json!({"snapshot": snapshot, "routes": view.routes});
    Ok(sdk::view(
        "System Information",
        json!({
            "type":"List","props":{"searchBarPlaceholder":"Search system information"},"children":sections
        }),
        view.actions,
    ))
}

async fn invoke(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    let id = payload["actionId"].as_str().ok_or("Missing action id")?;
    let route = state["routes"]
        .get(id)
        .ok_or("Action is no longer available")?;
    match route["verb"].as_str() {
        Some("copy") => {
            let value = route["value"].as_str().ok_or("Missing copy value")?;
            if !acknowledged(&sdk::copy(ctx, value).await?) {
                return Err("Tezbar could not copy the value".into());
            }
            Ok(sdk::unchanged())
        }
        Some("settings") => {
            let target = if cfg!(windows) {
                "ms-settings:storagesense"
            } else {
                "x-apple.systempreferences:com.apple.settings.Storage"
            };
            if !acknowledged(&sdk::open(ctx, target).await?) {
                return Err("Tezbar could not open storage settings".into());
            }
            Ok(sdk::unchanged())
        }
        Some("quit") => {
            let mut snapshot: Snapshot =
                serde_json::from_value(state["snapshot"].clone()).map_err(|e| e.to_string())?;
            let pid = route["pid"].as_u64().ok_or("Missing process ID")?;
            let index = snapshot
                .processes
                .iter()
                .position(|process| u64::from(process.pid) == pid)
                .ok_or("Process is no longer listed")?;
            let process = &snapshot.processes[index];
            if process.pid <= 1 || process.pid == std::process::id() || process.identity.is_none() {
                return Err("This process cannot be quit".into());
            }
            if !confirm(
                ctx,
                &format!("Quit {} (PID {})?", process.name, process.pid),
                "Quit Process",
            )
            .await?
            {
                return Ok(sdk::unchanged());
            }
            before_effect(ctx).await?;
            platform::terminate(process)?;
            snapshot.processes.remove(index);
            render(state, snapshot)
        }
        _ => Err("Unknown action".into()),
    }
}

fn storage(total: u64, free: u64) -> String {
    let gb = |bytes: u64| bytes as f64 / 1e9;
    format!(
        "{:.2} GB used of {:.2} GB ({:.2} GB available)",
        gb(total.saturating_sub(free)),
        gb(total),
        gb(free)
    )
}

fn memory(bytes: u64) -> String {
    format!("{:.2} GB", bytes as f64 / 1024_f64.powi(3))
}
