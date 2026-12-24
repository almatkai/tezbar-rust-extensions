use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use sysinfo::{Components, Disks, Networks, System, MINIMUM_CPU_UPDATE_INTERVAL};
use tezbar_extension_sdk::{no_view, BoxFuture, CoreResult, Extension, ExtensionContext};
use tezbar_system_port_support::{item, list, serve, unsupported, Tray};

const VIEW: &str = "system-monitor";
const MENU: &str = "menubar-system-monitor";
const COMMANDS: &[&str] = &[VIEW, MENU];

struct Monitor {
    system: System,
    disks: Disks,
    networks: Networks,
    components: Components,
    sampled: Instant,
}

impl Monitor {
    fn new() -> Self {
        let mut system = System::new();
        system.refresh_cpu_usage();
        Self {
            system,
            disks: Disks::new(),
            networks: Networks::new_with_refreshed_list(),
            components: Components::new(),
            sampled: Instant::now(),
        }
    }

    fn render(&mut self, prefs: &Value) -> Value {
        let elapsed = self.sampled.elapsed();
        if elapsed < MINIMUM_CPU_UPDATE_INTERVAL {
            std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL - elapsed);
        }
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.disks.refresh(true);
        self.components.refresh(true);
        self.networks.refresh(true);
        let elapsed = self.sampled.elapsed().as_secs_f64();
        self.sampled = Instant::now();

        let want_free = |name| prefs[name].as_str() == Some("free");
        let used_cpu = f64::from(self.system.global_cpu_usage()).clamp(0.0, 100.0);
        let cpu = if want_free("displayModeCpu") {
            format!("{:.1}% free", 100.0 - used_cpu)
        } else {
            format!("{used_cpu:.1}% used")
        };
        let mut rows = vec![
            item("cpu", "CPU", &cpu, &[]),
            item(
                "cores",
                "Logical Cores",
                &self.system.cpus().len().to_string(),
                &[],
            ),
            item(
                "memory",
                "Memory",
                &usage(
                    self.system.used_memory(),
                    self.system.total_memory(),
                    want_free("displayModeMemory"),
                ),
                &[],
            ),
            item(
                "swap",
                "Swap",
                &usage(
                    self.system.used_swap(),
                    self.system.total_swap(),
                    want_free("displayModeMemory"),
                ),
                &[],
            ),
        ];

        for (index, disk) in self.disks.list().iter().enumerate() {
            rows.push(item(
                &format!("disk-{index}"),
                &disk.mount_point().to_string_lossy(),
                &usage(
                    disk.total_space().saturating_sub(disk.available_space()),
                    disk.total_space(),
                    prefs["displayModeDisk"] != "used",
                ),
                &[],
            ));
        }
        let (received, transmitted) = self.networks.values().fold((0u64, 0u64), |counts, net| {
            (
                counts.0.saturating_add(net.received()),
                counts.1.saturating_add(net.transmitted()),
            )
        });
        let network = format!(
            "↓ {}/s · ↑ {}/s",
            bytes((received as f64 / elapsed) as u64),
            bytes((transmitted as f64 / elapsed) as u64),
        );
        rows.push(item("network", "Network", &network, &[]));

        let max = self
            .components
            .iter()
            .filter_map(|component| component.temperature())
            .filter(|value| value.is_finite())
            .reduce(f32::max);
        let temperature = max.map_or_else(
            || "Unavailable".to_owned(),
            |v| format!("{v:.1} °C (highest sensor)"),
        );
        rows.push(item("temperature", "Temperature", &temperature, &[]));
        let battery = battery()
            .map(|(percent, plugged)| {
                let value = if prefs["displayModeBattery"] == "used" {
                    100 - percent
                } else {
                    percent
                };
                let mode = if prefs["displayModeBattery"] == "used" {
                    "used"
                } else {
                    "remaining"
                };
                let source = if plugged { "AC power" } else { "battery power" };
                format!("{value}% {mode} · {source}")
            })
            .unwrap_or_else(|| "Unavailable".to_owned());
        rows.push(item("battery", "Battery", &battery, &[]));
        rows.push(item(
            "uptime",
            "Uptime",
            &format!(
                "{} h {} m",
                System::uptime() / 3600,
                System::uptime() / 60 % 60
            ),
            &[],
        ));
        list("System Monitor", rows, vec![], Some(3000))
    }
}

fn bytes(amount: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = amount as f64;
    for unit in UNITS {
        if value < 1023.95 || unit == "EiB" {
            return if unit == "B" {
                format!("{amount} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    unreachable!()
}

fn usage(used: u64, total: u64, free: bool) -> String {
    if total == 0 {
        return "Unavailable".into();
    }
    let used = used.min(total);
    let (value, label) = if free {
        (total - used, "free")
    } else {
        (used, "used")
    };
    format!(
        "{:.1}% {label} · {} / {}",
        value as f64 / total as f64 * 100.0,
        bytes(value),
        bytes(total)
    )
}

#[cfg(windows)]
fn battery() -> Option<(u8, bool)> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status = SYSTEM_POWER_STATUS::default();
    // Windows initializes this fixed-size structure synchronously on success.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    (ok != 0 && status.BatteryLifePercent <= 100 && status.ACLineStatus <= 1)
        .then_some((status.BatteryLifePercent, status.ACLineStatus == 1))
}

#[cfg(target_os = "macos")]
fn battery() -> Option<(u8, bool)> {
    let output = std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_pmset(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(any(target_os = "macos", test))]
fn parse_pmset(text: &str) -> Option<(u8, bool)> {
    let mut lines = text.lines();
    let source = lines.next()?;
    let ac = if source.contains("'AC Power'") {
        true
    } else if source.contains("'Battery Power'") {
        false
    } else {
        return None;
    };
    let percent = lines.find_map(|line| {
        let before = line.split_once('%')?.0;
        before
            .split_whitespace()
            .last()?
            .parse::<u8>()
            .ok()
            .filter(|n| *n <= 100)
    })?;
    Some((percent, ac))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn battery() -> Option<(u8, bool)> {
    None
}

#[derive(Default)]
struct SystemMonitor {
    monitor: Mutex<Option<Monitor>>,
    tray: Tray,
}

impl SystemMonitor {
    async fn start_tray(&self, preferences: &Value) -> Result<(), String> {
        let mut system = System::new();
        let mut disks = Disks::new();
        system.refresh_cpu_usage();
        let initial_sample = Instant::now();
        self.tray
            .start(
                MENU,
                preferences.clone(),
                Duration::from_secs(10),
                move |_, prefs| {
                    system.refresh_memory();
                    disks.refresh(true);
                    let cpu = if initial_sample.elapsed() < MINIMUM_CPU_UPDATE_INTERVAL {
                        "Sampling CPU".to_owned()
                    } else {
                        system.refresh_cpu_usage();
                        let used = f64::from(system.global_cpu_usage()).clamp(0.0, 100.0);
                        if prefs["displayModeCpu"] == "free" {
                            format!("CPU {:.0}% free", 100.0 - used)
                        } else {
                            format!("CPU {used:.0}% used")
                        }
                    };
                    let memory = usage(
                        system.used_memory(),
                        system.total_memory(),
                        prefs["displayModeMemory"] == "free",
                    );
                    let mut items = vec![
                        json!({"id":"memory","title":format!("Memory · {memory}"),"enabled":false}),
                    ];
                    if let Some(disk) = disks.list().first() {
                        let text = usage(
                            disk.total_space().saturating_sub(disk.available_space()),
                            disk.total_space(),
                            prefs["displayModeDisk"] != "used",
                        );
                        items.push(
                            json!({"id":"disk","title":format!("Disk · {text}"),"enabled":false}),
                        );
                    }
                    items.extend([
                        json!({"id":"open","title":"Open System Monitor","commandName":VIEW}),
                        json!({"id":"remove","title":"Remove System Monitor from Menu Bar"}),
                    ]);
                    Ok(json!({"title":cpu,"tooltip":"System Monitor","items":items}))
                },
            )
            .await
    }
}

impl Extension for SystemMonitor {
    fn id(&self) -> &'static str {
        "com.tezbar.native.raycast-system-monitor"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        COMMANDS
    }

    fn initialize<'a>(&'a self, ctx: &'a ExtensionContext) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move { self.tray.initialize(ctx) })
    }

    fn background_activate<'a>(
        &'a self,
        _: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["key"] != MENU {
                return Err("Unknown System Monitor background lease".into());
            }
            self.start_tray(&params["data"]).await?;
            Ok(json!({"active":true}))
        })
    }

    fn background_event<'a>(
        &'a self,
        _: &'a ExtensionContext,
        params: &'a Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if params["resourceId"] != MENU || params["actionId"] != "remove" {
                return Err("Unknown System Monitor menu action".into());
            }
            self.tray.remove(MENU).await
        })
    }

    fn handle<'a>(
        &'a self,
        _: &'a ExtensionContext,
        command: &'a str,
        operation: &'a str,
        payload: &'a Value,
        _: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" if command == MENU => {
                    self.start_tray(&payload["preferences"]).await?;
                    Ok(no_view("System Monitor menu enabled"))
                }
                "extension:run-command" | "extension:refresh-session" => {
                    let mut monitor = self
                        .monitor
                        .lock()
                        .map_err(|_| "System monitor lock unavailable")?;
                    Ok(monitor
                        .get_or_insert_with(Monitor::new)
                        .render(&payload["preferences"]))
                }
                "extension:dispose-session" | "extension:search-text-changed" => {
                    Ok(tezbar_extension_sdk::unchanged())
                }
                _ => unsupported(operation),
            }
        })
    }
}

fn main() {
    serve(SystemMonitor::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_and_missing_totals() {
        assert!(usage(25, 100, true).starts_with("75.0% free"));
        assert!(usage(150, 100, false).starts_with("100.0% used"));
        assert_eq!(usage(0, 0, true), "Unavailable");
        assert_eq!(bytes(1024 * 1024 - 1), "1.0 MiB");
    }

    #[test]
    fn battery_source_and_level() {
        assert_eq!(
            parse_pmset("Now drawing from 'AC Power'\n -InternalBattery-0 86%; charging"),
            Some((86, true))
        );
        assert_eq!(
            parse_pmset("Now drawing from 'Battery Power'\n -InternalBattery-0 20%; discharging"),
            Some((20, false))
        );
        assert_eq!(parse_pmset("Now drawing from 'AC Power'"), None);
    }
}
