#[cfg(not(feature = "fixture-system"))]
use crate::{checked, process};
use crate::{title, ACTION, RUN};
#[cfg(any(target_os = "macos", feature = "fixture-system"))]
use plist::{Dictionary, Value as Plist};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};

#[derive(Default)]
pub struct Adapter;

type Rows = Vec<(&'static str, Option<String>)>;

#[cfg(any(target_os = "macos", feature = "fixture-system"))]
fn field(dict: &Dictionary, key: &str) -> Option<i64> {
    let number = dict.get(key)?;
    number
        .as_signed_integer()
        .or_else(|| number.as_unsigned_integer().map(|n| n as i64))
}

fn minutes(value: Option<i64>) -> Option<String> {
    let value = value.filter(|n| (0..=24 * 60).contains(n))?;
    Some(format!("{} h {} min", value / 60, value % 60))
}

fn charge(current: Option<i64>, full: Option<i64>, unit: &str) -> Option<String> {
    Some(format!("{} / {} {unit}", current?, full?))
}

fn health(full: Option<i64>, design: Option<i64>) -> Option<String> {
    let full = full.filter(|n| *n > 0)? as f64;
    let design = design.filter(|n| *n > 0)? as f64;
    Some(format!("{:.0}%", full * 100. / design))
}

fn temperature(celsius: f64) -> String {
    format!("{celsius:.1} °C / {:.1} °F", celsius * 1.8 + 32.)
}

#[cfg(any(target_os = "macos", feature = "fixture-system"))]
fn mac_rows(registry: &[u8], profiler: Option<&[u8]>) -> Result<Rows, String> {
    let registry = Plist::from_reader_xml(registry)
        .map_err(|err| format!("Invalid AppleSmartBattery data: {err}"))?;
    let battery = registry
        .as_array()
        .and_then(|array| array.first())
        .and_then(Plist::as_dictionary)
        .ok_or("No AppleSmartBattery was found.")?;
    let profiler = profiler.and_then(|bytes| Plist::from_reader_xml(bytes).ok());
    let properties = profiler
        .as_ref()
        .and_then(Plist::as_array)
        .and_then(|array| array.first())
        .and_then(Plist::as_dictionary)
        .and_then(|root| root.get("_items"))
        .and_then(Plist::as_array)
        .into_iter()
        .flatten()
        .filter_map(Plist::as_dictionary)
        .find_map(|row| row.get("sppower_battery_health_info"))
        .and_then(Plist::as_dictionary);
    let profile = |key| {
        properties
            .and_then(|p| p.get(key))
            .and_then(Plist::as_string)
            .map(str::to_owned)
    };
    let value = |key| field(battery, key);
    let raw_current = value("AppleRawCurrentCapacity");
    let raw_full = value("AppleRawMaxCapacity").filter(|n| *n > 0);
    let current = value("CurrentCapacity");
    let full = value("MaxCapacity").filter(|n| *n > 0);
    let percentage = match (current, full) {
        (Some(current), Some(full)) => Some(format!(
            "{:.0}%",
            (current as f64 * 100. / full as f64).clamp(0., 100.)
        )),
        _ => None,
    };
    let power = value("Voltage").zip(value("Amperage")).map(|(mv, ma)| {
        // Legacy IOKit also represents negative amperage as a wrapped u32.
        let ma = if (i32::MAX as i64 + 1..=u32::MAX as i64).contains(&ma) {
            ma as i32 as i64
        } else {
            ma
        };
        format!("{:.1} W ({ma} mA)", mv as f64 * ma as f64 / 1_000_000.)
    });
    let source = battery
        .get("ExternalConnected")
        .and_then(Plist::as_boolean)
        .map(|connected| {
            if !connected {
                return "Battery".to_string();
            }
            let adapter = battery.get("AdapterDetails").and_then(Plist::as_dictionary);
            let name = adapter
                .and_then(|d| d.get("Name"))
                .and_then(Plist::as_string)
                .unwrap_or("Power Adapter");
            match adapter.and_then(|d| field(d, "Watts")) {
                Some(watts) => format!("{name} ({watts} W)"),
                None => name.to_string(),
            }
        });
    Ok(vec![
        ("Time Remaining", minutes(value("TimeRemaining"))),
        ("Percentage", percentage),
        ("Power Usage", power),
        (
            "Condition",
            profile("sppower_battery_health_condition").or_else(|| {
                value("PermanentFailureStatus").map(|n| {
                    if n == 0 {
                        "Normal"
                    } else {
                        "Service recommended"
                    }
                    .into()
                })
            }),
        ),
        (
            "Charge",
            charge(raw_current, raw_full, "mAh").or_else(|| {
                if full == Some(100) {
                    None
                } else {
                    charge(current, full, "mAh")
                }
            }),
        ),
        ("Cycle Count", value("CycleCount").map(|n| n.to_string())),
        (
            "Maximum Capacity",
            profile("sppower_battery_health_maximum_capacity").or_else(|| {
                health(
                    raw_full.or(full.filter(|n| *n > 100)),
                    value("DesignCapacity"),
                )
            }),
        ),
        ("Power Source", source),
        (
            "Temperature",
            value("Temperature")
                .filter(|n| *n != 0)
                .map(|n| temperature(n as f64 / 100.)),
        ),
    ])
}

#[cfg(any(windows, feature = "fixture-system"))]
fn windows_rows(bytes: &[u8]) -> Result<Rows, String> {
    let report: Value = serde_json::from_slice(bytes)
        .map_err(|err| format!("Invalid Windows battery data: {err}"))?;
    let battery = &report["battery"];
    let status = &report["status"];
    let design = report["design"]
        .as_i64()
        .filter(|n| (1..100_000_000).contains(n));
    let full = report["full"]
        .as_i64()
        .filter(|n| (1..100_000_000).contains(n));
    if battery.is_null() && status.is_null() && full.is_none() {
        return Err("No battery was reported by Windows.".into());
    }
    let percent = battery["EstimatedChargeRemaining"]
        .as_i64()
        .filter(|n| (0..=100).contains(n));
    let discharge = status["DischargeRate"]
        .as_i64()
        .filter(|n| (1..100_000_000).contains(n));
    let charging = status["ChargeRate"]
        .as_i64()
        .filter(|n| (1..100_000_000).contains(n));
    let condition = match battery["Status"].as_str() {
        Some("OK") => Some("Normal".to_string()),
        Some("Error" | "Degraded" | "Pred Fail") => Some("Service recommended".to_string()),
        _ => None,
    };
    Ok(vec![
        (
            "Time Remaining",
            minutes(battery["EstimatedRunTime"].as_i64()),
        ),
        ("Percentage", percent.map(|n| format!("{n}%"))),
        (
            "Power Usage",
            discharge
                .map(|n| format!("-{:.1} W", n as f64 / 1000.))
                .or_else(|| charging.map(|n| format!("+{:.1} W", n as f64 / 1000.))),
        ),
        ("Condition", condition),
        (
            "Charge",
            charge(
                status["RemainingCapacity"]
                    .as_i64()
                    .filter(|n| (0..100_000_000).contains(n)),
                full,
                "mWh",
            ),
        ),
        (
            "Cycle Count",
            report["cycles"]
                .as_i64()
                .filter(|n| (0..1_000_000).contains(n))
                .map(|n| n.to_string()),
        ),
        ("Maximum Capacity", health(full, design)),
        (
            "Power Source",
            status["PowerOnline"]
                .as_bool()
                .map(|online| if online { "Power Adapter" } else { "Battery" }.into()),
        ),
        (
            "Temperature",
            report["temperature"]
                .as_i64()
                .filter(|n| (2000..4000).contains(n))
                .map(|n| temperature(n as f64 / 10. - 273.15)),
        ),
    ])
}

#[cfg(all(not(feature = "fixture-system"), windows))]
async fn read() -> Result<Rows, String> {
    let script = include_str!("windows-battery.ps1");
    let powershell = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").ok_or("Windows SystemRoot is missing.")?,
    )
    .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let bytes = checked(
        process(
            powershell,
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ],
            18,
        )
        .await?,
        "Windows battery query",
    )?;
    windows_rows(&bytes)
}

#[cfg(all(not(feature = "fixture-system"), target_os = "macos"))]
async fn read() -> Result<Rows, String> {
    let registry = checked(
        process("/usr/sbin/ioreg", &["-arn", "AppleSmartBattery"], 8).await?,
        "AppleSmartBattery query",
    )?;
    let profiler = process(
        "/usr/sbin/system_profiler",
        &["SPPowerDataType", "-xml"],
        10,
    )
    .await
    .ok()
    .filter(|out| out.status.success())
    .map(|out| out.stdout);
    mac_rows(&registry, profiler.as_deref())
}

#[cfg(all(
    not(feature = "fixture-system"),
    not(any(windows, target_os = "macos"))
))]
async fn read() -> Result<Rows, String> {
    Err("Battery Health supports Windows and macOS.".into())
}

#[cfg(feature = "fixture-system")]
async fn read() -> Result<Rows, String> {
    match std::env::var("TEZBAR_PORT_TEST_BATTERY").as_deref() {
        Ok("mac") => mac_rows(include_bytes!("../tests/fixtures/battery.plist"), None),
        Ok("windows") => windows_rows(include_bytes!("../tests/fixtures/battery.json")),
        _ => Err("Fixture: no battery.".into()),
    }
}

impl Extension for Adapter {
    fn id(&self) -> &'static str {
        "com.tezbar.native.battery-health"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        _: &'a ExtensionContext,
        _: &'a str,
        op: &'a str,
        payload: &'a Value,
        _: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            if op != RUN && (op != ACTION || payload["actionId"] != "refresh") {
                return Ok(sdk::unchanged());
            }
            let actions =
                vec![json!({"id":"refresh","title":"Refresh Battery Information","kind":"Action"})];
            let rows = match read().await {
                Ok(rows) => rows,
                Err(error) => return Ok(title("Battery Health", &error, actions)),
            };
            let items: Vec<_> = rows.into_iter().map(|(label, value)| {
                json!({"type":"List.Item","props":{"id":label,"title":label,"subtitle":value.as_deref().unwrap_or("Unavailable")}})
            }).collect();
            Ok(sdk::view(
                "Battery Health",
                json!({"type":"List","children":items}),
                actions,
            ))
        })
    }
}
