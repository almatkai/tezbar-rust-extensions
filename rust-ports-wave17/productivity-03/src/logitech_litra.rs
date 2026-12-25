//! Logitech Litra: controls the lamps with the `litra` command line program.
use crate::shared::{self, change_list, list, open_settings, preference, row, say, step, Step};
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const PAGE: &str = "https://github.com/timrogers/litra-rs";
const STORE: &str = "presets";
const COLORS: [&str; 7] = ["White", "Red", "Green", "Blue", "Yellow", "Cyan", "Magenta"];

/// Why the lamps cannot be shown.
enum Trouble {
    /// The program is missing or its version does not fit.
    Setup(String),
    Failed(String),
}

type Version = (u64, u64, u64);

/// "litra 3.2.0" gives (3, 2, 0).
fn version(output: &str) -> Option<Version> {
    let number = output.split_whitespace().nth(1)?.trim_start_matches('v');
    let number = number.split(['-', '+']).next()?;
    let mut parts = number.split('.').map(str::parse::<u64>);
    let version = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    parts.next().is_none().then_some(version)
}

fn check(version: Option<Version>) -> Result<Version, String> {
    let Some(found) = version else {
        return Err("The program at the path in the settings is not the litra command line tool.".into());
    };
    let name = format!("{}.{}.{}", found.0, found.1, found.2);
    if found < (2, 4, 0) {
        return Err(format!("Version {name} of litra is too old. Install version 2.4.0 or newer."));
    }
    if matches!(found, (3, 0, 0) | (3, 1, 0)) {
        return Err(format!("Version {name} of litra has known faults. Install a newer version."));
    }
    if found.0 > 3 {
        return Err(format!("Version {name} of litra is newer than this extension supports. Install a 3.x version."));
    }
    Ok(found)
}

struct Litra(PathBuf);

impl Litra {
    fn find(payload: &Value) -> Result<Self, String> {
        let raw = preference(payload, "litraBinaryPath");
        if raw.is_empty() {
            return Err("This extension uses the free litra command line tool. Install it, then enter its full path in the settings.".into());
        }
        let path = shared::expand_home(&raw);
        if !path.is_absolute() || !path.is_file() {
            return Err("There is no program at the litra path in the settings. Enter the full path of the litra tool.".into());
        }
        Ok(Self(path))
    }

    async fn run(&self, arguments: &[&str]) -> Result<String, String> {
        let mut command = tokio::process::Command::new(&self.0);
        command.args(arguments).env("LITRA_DISABLE_UPDATE_CHECK", "1").kill_on_drop(true);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let done = tokio::time::timeout(Duration::from_secs(8), command.output())
            .await
            .map_err(|_| "litra did not answer in time. Reconnect the lamp and try again.")?
            .map_err(|_| "litra could not be started. Check its path in the settings.")?;
        if done.status.success() {
            return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&done.stderr);
        let line = said.lines().map(|line| ui::clean_line(line, 300)).find(|line| !line.is_empty());
        Err(line.map_or_else(|| "litra reported a failure without a reason".into(), |line| format!("litra: {line}")))
    }

    async fn devices(&self) -> Result<Vec<Lamp>, Trouble> {
        let output = self.run(&["--version"]).await.map_err(Trouble::Failed)?;
        let version = check(version(&output)).map_err(Trouble::Setup)?;
        let output = self.run(&["devices", "--json"]).await.map_err(Trouble::Failed)?;
        let devices: Value = serde_json::from_str(output.trim())
            .map_err(|_| Trouble::Failed("litra returned a list of lamps that could not be read".into()))?;
        Ok(list(&devices).iter().filter_map(|raw| lamp(raw, version.0)).collect())
    }
}

#[derive(Debug, PartialEq)]
struct Lamp {
    path: String,
    name: String,
    on: bool,
    front: String,
    /// Set when the back light can be controlled.
    back: Option<String>,
    /// The lamp has a back light, but this version of litra cannot control it.
    outdated: bool,
}

fn lamp(raw: &Value, major: u64) -> Option<Lamp> {
    let path = raw["device_path"].as_str().filter(|path| !path.is_empty())?;
    // Version 2 has the readable name in `device_type`, version 3 in a field of its own.
    let name = match shared::show(&raw["device_type_display"]) {
        name if name.is_empty() => shared::show(&raw["device_type"]),
        name => name,
    };
    let light = |on: &Value| if on == true { "On" } else { "Off" };
    let two_sided = raw["has_back_side"] == true || name.to_lowercase().contains("beam lx");
    let level = shared::int(&raw["back_brightness_percentage"]);
    let on = raw["is_on"] == true;
    let measured = |key: &str, unit: &str| shared::int(&raw[key]).map(|value| format!(" · {value} {unit}")).unwrap_or_default();
    Some(Lamp {
        path: path.to_owned(),
        name: if name.is_empty() { "Litra".into() } else { name },
        on,
        front: format!("{}{}{}", light(&raw["is_on"]), measured("brightness_in_lumen", "lm"), measured("temperature_in_kelvin", "K")),
        back: (two_sided && major > 2).then(|| {
            let level = level.map(|level| format!(" · {level}%")).unwrap_or_default();
            format!("Back {}{level}", light(&raw["is_back_on"]))
        }),
        outdated: two_sided && major == 2,
    })
}

/// The arguments for litra. The path of the lamp always comes last.
fn arguments<'a>(what: &'a str, value: &'a str, path: &'a str) -> Option<Vec<&'a str>> {
    let mut out = match what {
        "toggle" | "back-toggle" => vec![what],
        "temperature" => vec![what, "--value", value],
        "brightness" | "back-brightness" => vec![what, "--percentage", value],
        "back-color" => vec![what, "--color", value],
        _ => return None,
    };
    out.extend(["--device-path", path]);
    Some(out)
}

fn supported(kind: &str) -> Vec<i64> {
    if kind == "temperature" { (27..=65).map(|n| n * 100).collect() } else { (1..=10).map(|n| n * 10).collect() }
}

/// The presets that are switched on, in order. Anything else in the store is ignored.
fn enabled(store: &Value, kind: &str) -> Vec<i64> {
    let saved: Vec<i64> = list(&store[kind]).iter().filter_map(shared::int).collect();
    supported(kind).into_iter().filter(|value| saved.contains(value)).collect()
}

fn setup(state: &mut Value, text: &str) -> Value {
    let mut view = ui::View::default();
    let actions = [
        view.action("Open Settings", "settings", Value::Null),
        view.action("How to Install litra", "open", PAGE),
        view.action("Refresh", "refresh", Value::Null),
    ];
    shared::notice(state, view, "Set Up litra", text, &actions, None)
}

fn lamp_row(view: &mut ui::View, lamp: &Lamp, presets: &Value) -> Value {
    let act = |view: &mut ui::View, title: String, what: &str, value: String, said: String| {
        view.action(&title, "do", json!({"what": what, "value": value, "path": lamp.path, "said": said}))
    };
    let title = if lamp.on { "Turn Off" } else { "Turn On" };
    let mut actions = vec![act(view, title.into(), "toggle", String::new(), String::new())];
    for value in enabled(presets, "temperature") {
        actions.push(act(view, format!("Set Temperature to {value} K"), "temperature", value.to_string(), format!("{} is set to {value} K", lamp.name)));
    }
    for value in enabled(presets, "brightness") {
        actions.push(act(view, format!("Set Brightness to {value}%"), "brightness", value.to_string(), format!("{} is set to {value}%", lamp.name)));
    }
    if lamp.back.is_some() {
        actions.push(act(view, "Switch Back Light On or Off".into(), "back-toggle", String::new(), "Back light switched".into()));
        for value in enabled(presets, "brightness") {
            actions.push(act(view, format!("Set Back Light to {value}%"), "back-brightness", value.to_string(), format!("The back light is set to {value}%")));
        }
        for color in COLORS {
            actions.push(act(view, format!("Make Back Light {color}"), "back-color", color.to_lowercase(), format!("The back light is {}", color.to_lowercase())));
        }
    }
    if lamp.outdated {
        actions.push(view.action("Update litra for the Back Light", "open", PAGE));
    }
    actions.push(view.action("Refresh", "refresh", Value::Null));
    let subtitle = if lamp.outdated { "Update litra to control the back light" } else { "" };
    let accessories = [lamp.front.clone(), lamp.back.clone().unwrap_or_default()];
    row(&lamp.path, &lamp.name, subtitle, "💡", &accessories, &actions)
}

fn devices_view(state: &mut Value, lamps: Result<Vec<Lamp>, Trouble>, presets: &Value) -> Value {
    let lamps = match lamps {
        Ok(lamps) => lamps,
        Err(Trouble::Setup(text)) => return setup(state, &text),
        Err(Trouble::Failed(text)) => return shared::failed(state, "Could Not Read the Lamps", &text),
    };
    let mut view = ui::View::default();
    if lamps.is_empty() {
        let actions = [view.action("Refresh", "refresh", Value::Null)];
        let text = "Connect a Litra Glow, Litra Beam or Litra Beam LX with its USB cable, then refresh.";
        return shared::notice(state, view, "No Lamps Found", text, &actions, None);
    }
    let rows = lamps.iter().map(|lamp| lamp_row(&mut view, lamp, presets)).collect();
    let root = ui::node("List", json!({"searchBarPlaceholder": "Search lamps"}), rows);
    shared::finish(state, view, "Manage Devices", root)
}

async fn devices(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: Option<Value>) -> CoreResult {
    let litra = match Litra::find(payload) {
        Ok(litra) => litra,
        Err(text) => return Ok(setup(state, &text)),
    };
    let presets = sdk::read_store(ctx, STORE).await?;
    let Some(data) = verb else {
        return Ok(devices_view(state, litra.devices().await, &presets));
    };
    let (what, value, path) = (ui::text(&data, "what"), ui::text(&data, "value"), ui::text(&data, "path"));
    litra.run(&arguments(what, value, path).ok_or("Unknown lamp command")?).await?;
    let lamps = litra.devices().await;
    let now = lamps.as_ref().ok().and_then(|lamps| lamps.iter().find(|lamp| lamp.path == path));
    let said = match (what, now) {
        ("toggle", Some(lamp)) => format!("{} is {}", lamp.name, if lamp.on { "on" } else { "off" }),
        ("toggle", None) => "Lamp switched".into(),
        _ => ui::text(&data, "said").to_owned(),
    };
    Ok(say(devices_view(state, lamps, &presets), &said))
}

async fn presets(ctx: &ExtensionContext, kind: &'static str, state: &mut Value, verb: Option<Value>) -> CoreResult {
    if let Some(data) = verb {
        let value = shared::int(&data["value"]).filter(|value| supported(kind).contains(value)).ok_or("Unknown preset")?;
        let on = data["on"] == true;
        change_list(ctx, STORE, kind, move |saved| {
            saved.retain(|old| shared::int(old) != Some(value));
            if on {
                saved.push(json!(value));
            }
            Ok(())
        })
        .await?;
    }
    let store = sdk::read_store(ctx, STORE).await?;
    let (on, unit) = (enabled(&store, kind), if kind == "temperature" { " K" } else { "%" });
    let mut view = ui::View::default();
    let rows = supported(kind).into_iter().map(|value| {
        let active = on.contains(&value);
        let (title, icon) = if active { ("Disable", "raycast-checkmark-16") } else { ("Enable", "raycast-minus-16") };
        let actions = [view.action(title, "do", json!({"value": value, "on": !active}))];
        let state = if active { "Enabled" } else { "" };
        row(&format!("{kind}-{value}"), &format!("{value}{unit}"), "", icon, &[state.into()], &actions)
    });
    let rows = rows.collect();
    let title = if kind == "temperature" { "Temperature Presets" } else { "Brightness Presets" };
    let root = ui::node("List", json!({"searchBarPlaceholder": "Enabled presets appear as actions of your lamps"}), rows);
    Ok(shared::finish(state, view, title, root))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let verb = match step(ctx, op, payload, state, json!({"screen": command})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show { .. } => None,
        Step::Verb(verb, data) if verb == "do" => Some(data),
        Step::Verb(..) => return open_settings(ctx).await,
    };
    match command {
        "manage-temperature-presets" => presets(ctx, "temperature", state, verb).await,
        "manage-brightness-presets" => presets(ctx, "brightness", state, verb).await,
        _ => devices(ctx, payload, state, verb).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_checked() {
        assert_eq!(version("litra 3.2.0\n"), Some((3, 2, 0)));
        assert_eq!(version("litra 2.4.1-beta.1"), Some((2, 4, 1)));
        for bad in ["", "litra", "litra three", "litra 3.2", "litra 1.2.3.4"] {
            assert_eq!(version(bad), None, "{bad}");
        }
        assert!(check(Some((2, 4, 0))).is_ok() && check(Some((3, 1, 1))).is_ok());
        for (bad, reason) in [((2, 3, 9), "too old"), ((3, 0, 0), "known faults"), ((3, 1, 0), "known faults"), ((4, 0, 0), "newer")] {
            assert!(check(Some(bad)).unwrap_err().contains(reason), "{bad:?}");
        }
        assert!(check(None).is_err());
    }

    #[test]
    fn both_shapes_of_the_device_list_are_read() {
        let old = json!({"device_type": "Litra Beam LX", "device_path": "p1", "is_on": true, "brightness_in_lumen": 250, "temperature_in_kelvin": 4000});
        let lamp_old = lamp(&old, 2).unwrap();
        assert_eq!((lamp_old.name.as_str(), lamp_old.front.as_str(), lamp_old.back, lamp_old.outdated), ("Litra Beam LX", "On · 250 lm · 4000 K", None, true));
        let new = json!({"device_type": "beam_lx", "device_type_display": "Litra Beam LX", "has_back_side": true, "device_path": "p2",
            "is_on": false, "is_back_on": true, "back_brightness_percentage": 40});
        let lamp_new = lamp(&new, 3).unwrap();
        assert_eq!((lamp_new.front.as_str(), lamp_new.back.as_deref(), lamp_new.outdated), ("Off", Some("Back On · 40%"), false));
        assert_eq!(lamp(&json!({"device_type": "glow"}), 3), None);
        assert_eq!(lamp(&json!("odd"), 3), None);
    }

    #[test]
    fn commands_and_presets_are_limited_to_known_ones() {
        assert_eq!(arguments("brightness", "50", "/dev/x").unwrap(), ["brightness", "--percentage", "50", "--device-path", "/dev/x"]);
        assert_eq!(arguments("back-toggle", "", "x").unwrap(), ["back-toggle", "--device-path", "x"]);
        assert_eq!(arguments("mcp", "", "x"), None);
        assert_eq!((supported("temperature").len(), supported("brightness").len()), (39, 10));
        assert_eq!(enabled(&json!({"brightness": [90, "20", 15, null, 20]}), "brightness"), [20, 90]);
        assert!(enabled(&json!({"brightness": "x"}), "brightness").is_empty());
    }
}
