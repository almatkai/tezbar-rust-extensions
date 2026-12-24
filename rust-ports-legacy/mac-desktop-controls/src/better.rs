use crate::{checkpoint, confirm, effect, empty, list, matches_query, row, section, text, View};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const BUNDLE_ID: &str = "pro.betterdisplay.BetterDisplay";
const RELATIVE_EXECUTABLE: &str = "Contents/MacOS/BetterDisplay";
const OUTPUT_LIMIT: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct FileIdentity {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

#[cfg(unix)]
fn identify(path: &Path, executable: bool) -> Result<FileIdentity, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| "BetterDisplay application files are unavailable")?;
    if !meta.is_file()
        || (executable && meta.permissions().mode() & 0o111 == 0)
        || fs::canonicalize(path).ok().as_deref() != Some(path)
    {
        return Err("BetterDisplay application contains an invalid or redirected file".into());
    }
    Ok(FileIdentity {
        device: meta.dev(),
        inode: meta.ino(),
        size: meta.len(),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

#[cfg(not(unix))]
fn identify(_path: &Path, _executable: bool) -> Result<FileIdentity, String> {
    Err("BetterDisplay requires macOS".into())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Cli {
    bundle: PathBuf,
    info: FileIdentity,
    binary: FileIdentity,
}

impl Cli {
    fn new(bundle: &Path) -> Result<Self, String> {
        if !bundle.is_absolute() {
            return Err("Select a BetterDisplay application bundle".into());
        }
        let bundle =
            fs::canonicalize(bundle).map_err(|_| "BetterDisplay application was not found")?;
        if !bundle.is_dir() || bundle.extension().and_then(|ext| ext.to_str()) != Some("app") {
            return Err("Select a BetterDisplay application bundle".into());
        }
        let info_path = bundle.join("Contents/Info.plist");
        let info = identify(&info_path, false)?;
        if info.size > 1024 * 1024 {
            return Err("BetterDisplay bundle metadata is too large".into());
        }
        let metadata = plist::Value::from_file(&info_path)
            .map_err(|_| "BetterDisplay Info.plist is invalid")?;
        let dict = metadata
            .as_dictionary()
            .ok_or("BetterDisplay Info.plist is invalid")?;
        if dict
            .get("CFBundleIdentifier")
            .and_then(plist::Value::as_string)
            != Some(BUNDLE_ID)
            || dict
                .get("CFBundleExecutable")
                .and_then(plist::Value::as_string)
                != Some("BetterDisplay")
        {
            return Err(
                "The selected application does not have BetterDisplay’s bundle identity".into(),
            );
        }
        let binary = identify(&bundle.join(RELATIVE_EXECUTABLE), true)?;
        Ok(Self {
            bundle,
            info,
            binary,
        })
    }

    fn revalidate(&self) -> Result<(), String> {
        if Self::new(&self.bundle)? != *self {
            return Err("The BetterDisplay app changed. Reload the command.".into());
        }
        Ok(())
    }

    async fn run(&self, args: &[String]) -> Result<String, String> {
        self.revalidate()?;
        let output = command(&self.bundle.join(RELATIVE_EXECUTABLE), args).await?;
        let lower = output.to_ascii_lowercase();
        if lower.starts_with("error") || lower.starts_with("failed") {
            return Err("BetterDisplay could not complete the requested operation".into());
        }
        Ok(output)
    }

    async fn get(&self, feature: &str, display: &Device) -> Result<String, String> {
        self.run(&[
            "get".into(),
            display.selector(),
            format!("-feature={feature}"),
        ])
        .await
    }

    async fn devices(&self) -> Result<Vec<Device>, String> {
        let output = self.run(&["get".into(), "-identifiers".into()]).await?;
        let raw = if output.starts_with('[') {
            output
        } else {
            format!("[{output}]")
        };
        let values: Vec<Value> =
            serde_json::from_str(&raw).map_err(|_| "BetterDisplay returned invalid identifiers")?;
        let mut devices = Vec::new();
        let mut tags = HashSet::new();
        for value in values {
            let Some(device) = Device::parse(&value)? else {
                continue;
            };
            if !tags.insert(device.tag) {
                return Err("BetterDisplay returned duplicate display tags".into());
            }
            devices.push(device);
        }
        if devices.len() > 16 {
            return Err("BetterDisplay returned too many displays".into());
        }
        Ok(devices)
    }
}

async fn command(path: &Path, args: &[String]) -> Result<String, String> {
    let mut child = Command::new(path)
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not run BetterDisplay integration command")?;
    let mut stream = child
        .stdout
        .take()
        .ok_or("BetterDisplay output is unavailable")?
        .take(OUTPUT_LIMIT + 1);
    let mut bytes = Vec::new();
    timeout(Duration::from_secs(3), async {
        stream
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| "Could not read BetterDisplay output")?;
        if bytes.len() as u64 > OUTPUT_LIMIT {
            return Err("BetterDisplay output is too large");
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "Could not wait for BetterDisplay")?;
        if !status.success() {
            return Err("BetterDisplay integration command failed");
        }
        Ok(())
    })
    .await
    .map_err(|_| "BetterDisplay integration command timed out")??;
    String::from_utf8(bytes)
        .map(|s| s.trim().to_owned())
        .map_err(|_| "BetterDisplay returned invalid UTF-8".into())
}

async fn selected_cli(ctx: &ExtensionContext, state: &Value) -> Result<Cli, String> {
    let selected = &state["preferences"]["betterdisplayApp"];
    if let Some(path) = selected["path"]
        .as_str()
        .or_else(|| selected.as_str().filter(|s| s.starts_with('/')))
    {
        return Cli::new(Path::new(path));
    }
    let id = selected
        .as_str()
        .or_else(|| selected["bundleId"].as_str())
        .unwrap_or_default();
    if !id.is_empty() && id != BUNDLE_ID {
        return Err("Select BetterDisplay in Extension Settings".into());
    }
    if let Ok(apps) = effect(ctx, "host.apps.list", json!({})).await {
        for app in apps
            .as_array()
            .into_iter()
            .flatten()
            .filter(|app| app["bundleId"] == BUNDLE_ID)
        {
            if let Some(path) = app["path"].as_str() {
                if let Ok(cli) = Cli::new(Path::new(path)) {
                    return Ok(cli);
                }
            }
        }
    }
    let system = Path::new("/Applications/BetterDisplay.app");
    if system.exists() {
        return Cli::new(system);
    }
    if let Some(home) = std::env::var_os("HOME") {
        let user_app = PathBuf::from(home).join("Applications/BetterDisplay.app");
        if user_app.exists() {
            return Cli::new(&user_app);
        }
    }
    Err("Install BetterDisplay or select its application in Extension Settings".into())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Device {
    tag: u64,
    uuid: String,
    kind: String,
    name: String,
}

fn unsigned(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn valid_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

impl Device {
    fn parse(value: &Value) -> Result<Option<Self>, String> {
        let kind = text(value, "deviceType");
        if !matches!(kind, "Display" | "VirtualScreen") {
            return Ok(None);
        }
        let tag = unsigned(&value["tagID"])
            .filter(|tag| *tag > 0)
            .ok_or("BetterDisplay returned an invalid display tag")?;
        let uuid = text(value, "UUID").to_ascii_lowercase();
        let name = text(value, "name").trim();
        Ok(Some(Self {
            tag,
            uuid,
            kind: kind.into(),
            name: if name.is_empty() {
                format!("Display {tag}")
            } else {
                name.chars().take(160).collect()
            },
        }))
    }

    fn selector(&self) -> String {
        format!("-tagID={}", self.tag)
    }

    fn unique(&self, devices: &[Self]) -> bool {
        valid_uuid(&self.uuid) && devices.iter().filter(|item| item.uuid == self.uuid).count() == 1
    }

    async fn check(&self, cli: &Cli) -> Result<Vec<Self>, String> {
        let devices = cli.devices().await?;
        if !devices.contains(self) || !self.unique(&devices) {
            return Err("The selected display changed or no longer has a unique identity".into());
        }
        Ok(devices)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Resolution {
    number: u32,
    details: String,
}

fn safe_resolutions(output: &str) -> Vec<Resolution> {
    let mut options = Vec::new();
    let mut seen = HashSet::new();
    let mut duplicates = HashSet::new();
    for line in output.lines().take(1024) {
        let Some((number, details)) = line.trim().split_once(" - ") else {
            continue;
        };
        let Ok(number) = number.trim().parse::<u32>() else {
            continue;
        };
        let details = details.trim();
        if !seen.insert(number) {
            duplicates.insert(number);
        }
        let dimension = details
            .split_whitespace()
            .next()
            .and_then(|s| s.split_once('x'));
        if dimension.is_none_or(|(w, h)| {
            [w, h]
                .iter()
                .any(|n| n.parse::<u32>().ok().is_none_or(|n| n == 0))
        }) || details
            .split_whitespace()
            .any(|word| word.eq_ignore_ascii_case("unsafe"))
            || details.len() > 180
        {
            continue;
        }
        options.push(Resolution {
            number,
            details: details.into(),
        });
    }
    options.retain(|mode| !duplicates.contains(&mode.number));
    options
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Input {
    value: u8,
    #[serde(rename = "description")]
    title: String,
    ddc2ab: bool,
    priority: i32,
}

async fn inputs(device: &Device) -> Result<Vec<Input>, String> {
    #[cfg(feature = "fixture")]
    if crate::fixture::directory().is_some() {
        let values: Vec<Input> = crate::fixture::read("better-inputs.json")?;
        return Ok(values);
    }
    let output = command(
        Path::new("/usr/bin/defaults"),
        &[
            "read".into(),
            BUNDLE_ID.into(),
            format!("ddcCustomInputSources@Display:{}", device.tag),
        ],
    )
    .await
    .unwrap_or_default();
    if output.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&output)
        .map_err(|_| "BetterDisplay returned invalid custom input sources".into())
}

fn state_on(output: &str) -> Result<bool, String> {
    match output.to_ascii_lowercase().as_str() {
        "on" | "on,on" | "true" => Ok(true),
        "off" | "on,off" | "false" => Ok(false),
        _ => Err("BetterDisplay did not report a supported on/off state".into()),
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Level {
    Brightness,
    Contrast,
}

impl Level {
    fn key(self) -> &'static str {
        match self {
            Self::Brightness => "brightness",
            Self::Contrast => "contrast",
        }
    }

    fn bounds(self) -> (f64, f64) {
        match self {
            Self::Brightness => (0.0, 1.0),
            Self::Contrast => (-0.9, 0.9),
        }
    }

    fn parse(self, raw: &str) -> Result<f64, String> {
        let (min, max) = self.bounds();
        let level = raw
            .parse::<f64>()
            .ok()
            .filter(|level| (min..=max).contains(level));
        level.ok_or_else(|| format!("BetterDisplay did not report a valid {} level", self.key()))
    }

    fn increment(self, state: &Value) -> f64 {
        let key = format!("{}Increment", self.key());
        let value = &state["preferences"][key];
        value
            .as_f64()
            .or_else(|| value.as_str()?.parse().ok())
            .filter(|value| *value > 0.0 && *value <= 0.25)
            .unwrap_or(0.05)
    }
}

#[derive(Clone, Serialize, Deserialize)]
enum Control {
    Power {
        before: bool,
    },
    Pip {
        before: bool,
    },
    Adjust {
        level: Level,
        before: f64,
        desired: f64,
    },
    Resolution(Resolution),
    Input(Input),
}

#[derive(Clone, Serialize, Deserialize)]
enum Route {
    Settings,
    Back,
    Resolutions {
        cli: Cli,
        device: Device,
    },
    Inputs {
        cli: Cli,
        device: Device,
    },
    Set {
        cli: Cli,
        device: Device,
        control: Control,
    },
}

impl Control {
    fn label(&self) -> String {
        match self {
            Self::Power { before } => if *before {
                "Disconnect Display"
            } else {
                "Connect Display"
            }
            .into(),
            Self::Pip { before } => if *before {
                "Turn PIP Off"
            } else {
                "Turn PIP On"
            }
            .into(),
            Self::Adjust {
                level,
                before,
                desired,
            } => {
                let direction = if desired > before {
                    "Increase"
                } else {
                    "Decrease"
                };
                format!("{direction} {}", level.key())
            }
            Self::Resolution(_) => "Set Resolution".into(),
            Self::Input(_) => "Switch to This Input".into(),
        }
    }

    async fn args(&self, cli: &Cli, device: &Device) -> Result<Vec<String>, String> {
        let devices = device.check(cli).await?;
        let connected = state_on(&cli.get("connected", device).await?)?;
        if !connected && !matches!(self, Self::Power { before: false }) {
            return Err("The display is no longer connected".into());
        }
        let mut args = vec!["set".into(), format!("-UUID={}", device.uuid)];
        match self {
            Self::Power { before } => {
                if *before != connected {
                    return Err("The display connection state changed".into());
                }
                if connected {
                    let mut another = false;
                    for item in devices.iter().filter(|item| {
                        item != &device && item.kind == "Display" && item.unique(&devices)
                    }) {
                        if let Ok(raw) = cli.get("connected", item).await {
                            if state_on(&raw) == Ok(true) {
                                another = true;
                                break;
                            }
                        }
                    }
                    if !another {
                        return Err("Keep at least one physical display connected".into());
                    }
                }
                args.extend([
                    "-feature=connected".into(),
                    format!("-value={}", if *before { "off" } else { "on" }),
                ]);
            }
            Self::Pip { before } => {
                if state_on(&cli.get("pip", device).await?)? != *before {
                    return Err("The Picture in Picture state changed".into());
                }
                args.extend([
                    "-feature=pip".into(),
                    format!("-value={}", if *before { "off" } else { "on" }),
                ]);
            }
            Self::Adjust {
                level,
                before,
                desired,
            } => {
                let current = level.parse(&cli.get(level.key(), device).await?)?;
                if current != *before {
                    return Err(format!(
                        "The {} level changed. Refresh and try again.",
                        level.key()
                    ));
                }
                args.extend([
                    format!("-feature={}", level.key()),
                    format!("-value={desired:.6}"),
                ]);
            }
            Self::Resolution(mode) => {
                if !safe_resolutions(&cli.get("displayModeList", device).await?).contains(mode) {
                    return Err("The selected resolution changed or is no longer safe".into());
                }
                args.extend([
                    "-feature=displayModeNumber".into(),
                    format!("-value={}", mode.number),
                ]);
            }
            Self::Input(source) => {
                let options = inputs(device).await?;
                if source.priority <= 0
                    || !options.contains(source)
                    || options
                        .iter()
                        .filter(|item| item.value == source.value && item.ddc2ab == source.ddc2ab)
                        .count()
                        != 1
                {
                    return Err("The selected DDC input changed or is no longer enabled".into());
                }
                let (flag, feature) = if source.ddc2ab {
                    ("-ddcAlt", "-vcp=inputSelectAlt")
                } else {
                    ("-ddc", "-vcp=inputSelect")
                };
                args.extend([
                    flag.into(),
                    feature.into(),
                    format!("-value={}", source.value),
                ]);
            }
        }
        Ok(args)
    }

    fn summary(&self) -> String {
        match self {
            Self::Adjust { level, desired, .. } => {
                format!("Set {} to {:.0}%", level.key(), desired * 100.0)
            }
            Self::Resolution(mode) => format!("Set resolution to {}", mode.details),
            Self::Input(source) => format!("Switch input to {}", source.title),
            _ => self.label(),
        }
    }
}

fn action(view: &mut View, cli: &Cli, device: &Device, control: Control) -> String {
    view.action(
        &control.label(),
        json!(Route::Set {
            cli: cli.clone(),
            device: device.clone(),
            control
        }),
    )
}

#[derive(Clone, Serialize, Deserialize)]
enum Page {
    Resolutions(Device),
    Inputs(Device),
}

pub(crate) async fn handle(ctx: &ExtensionContext, state: &mut Value, route: Value) -> CoreResult {
    let mut view = View::default();
    let settings = view.action("Open Extension Settings", json!(Route::Settings));
    let route = if route.is_null() {
        None
    } else {
        Some(serde_json::from_value(route).map_err(|_| "Invalid BetterDisplay action")?)
    };
    if matches!(route, Some(Route::Settings)) {
        effect(ctx, "host.settings.open", json!({"section":"extensions"})).await?;
    }
    let cli = match selected_cli(ctx, state).await {
        Ok(cli) => cli,
        Err(error) if route.is_none() || matches!(route, Some(Route::Settings)) => {
            let root = list(
                state,
                "Search displays",
                vec![empty("BetterDisplay Unavailable", &error, vec![settings])],
            );
            return Ok(view.finish(state, "Manage Displays", root));
        }
        Err(error) => return Err(error),
    };
    let mut notice = None;
    match route {
        Some(r @ (Route::Resolutions { .. } | Route::Inputs { .. })) => {
            let (expected, device, input) = match r {
                Route::Resolutions { cli, device } => (cli, device, false),
                Route::Inputs { cli, device } => (cli, device, true),
                _ => unreachable!(),
            };
            if cli != expected {
                return Err("The selected BetterDisplay app changed".into());
            }
            device.check(&cli).await?;
            let page = if input {
                Page::Inputs(device)
            } else {
                Page::Resolutions(device)
            };
            // The route, rather than query text, determines the subview.
            state["page"] = json!(page);
            state["query"] = json!("");
        }
        Some(Route::Back) => {
            state["page"] = Value::Null;
            state["query"] = json!("");
        }
        Some(Route::Set {
            cli: expected,
            device,
            control,
        }) => {
            if cli != expected {
                return Err("The selected BetterDisplay app changed".into());
            }
            control.args(&cli, &device).await?;
            if confirm(
                ctx,
                &control.label(),
                &format!("{} on {}?", control.summary(), device.name),
                "Apply Change",
            )
            .await?
            {
                let args = control.args(&cli, &device).await?;
                checkpoint(ctx).await?;
                cli.run(&args).await?;
                notice = Some("Change sent to BetterDisplay");
                if matches!(control, Control::Resolution(_)) {
                    state["page"] = Value::Null;
                    state["query"] = json!("");
                }
            }
        }
        _ => {}
    }
    let title;
    let mut rows = Vec::new();
    if let Ok(page) = serde_json::from_value::<Page>(state["page"].clone()) {
        let back = view.action("Back to Displays", json!(Route::Back));
        rows.push(row(
            "back",
            "Back to Displays",
            notice.unwrap_or_default(),
            vec![back.clone()],
        ));
        match page {
            Page::Resolutions(device) => {
                title = format!("Resolutions for {}", device.name);
                device.check(&cli).await?;
                for mode in safe_resolutions(&cli.get("displayModeList", &device).await?) {
                    if matches_query(state, &mode.details) {
                        let actions = if mode
                            .details
                            .split_whitespace()
                            .any(|word| word == "Current")
                        {
                            Vec::new()
                        } else {
                            vec![action(
                                &mut view,
                                &cli,
                                &device,
                                Control::Resolution(mode.clone()),
                            )]
                        };
                        rows.push(row(&mode.number.to_string(), &mode.details, "", actions));
                    }
                }
                if rows.len() == 1 {
                    rows.push(empty(
                        "No Matching Safe Resolutions",
                        "Try another search.",
                        vec![back],
                    ));
                }
            }
            Page::Inputs(device) => {
                title = format!("Input Sources for {}", device.name);
                device.check(&cli).await?;
                let mut options = inputs(&device).await?;
                options.sort_by(|a, b| {
                    (b.priority > 0)
                        .cmp(&(a.priority > 0))
                        .then_with(|| a.title.cmp(&b.title))
                });
                for source in options
                    .iter()
                    .filter(|input| matches_query(state, &input.title))
                {
                    let unique = options
                        .iter()
                        .filter(|item| item.value == source.value && item.ddc2ab == source.ddc2ab)
                        .count()
                        == 1;
                    let actions = if source.priority > 0 && unique {
                        vec![action(
                            &mut view,
                            &cli,
                            &device,
                            Control::Input(source.clone()),
                        )]
                    } else {
                        Vec::new()
                    };
                    rows.push(row(
                        &format!("{}-{}", source.value, source.ddc2ab),
                        &source.title,
                        if source.priority <= 0 {
                            "Hidden in BetterDisplay"
                        } else {
                            ""
                        },
                        actions,
                    ));
                }
                if rows.len() == 1 {
                    rows.push(empty(
                        "No Matching Input Sources",
                        "Configure custom inputs in BetterDisplay settings.",
                        vec![back],
                    ));
                }
            }
        }
    } else {
        title = "Manage Displays".into();
        let devices = cli.devices().await?;
        let main = cli
            .run(&[
                "get".into(),
                "-identifiers".into(),
                "-displayWithMainStatus".into(),
            ])
            .await
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|value| Device::parse(&value).ok().flatten());
        for (kind, label) in [
            ("Display", "Displays"),
            ("VirtualScreen", "Virtual Screens"),
        ] {
            let mut group = Vec::new();
            for device in devices.iter().filter(|item| {
                item.kind == kind && matches_query(state, &format!("{label} {}", item.name))
            }) {
                let mut actions = Vec::new();
                let connected = cli
                    .get("connected", device)
                    .await
                    .ok()
                    .and_then(|raw| state_on(&raw).ok());
                let connection = match connected {
                    Some(true) => "On",
                    Some(false) => "Off",
                    None => "Unknown",
                };
                let mut details = vec![connection.to_owned()];
                if main.as_ref() == Some(device) {
                    details.push("Main Display".into());
                }
                if device.unique(&devices) {
                    if let Some(before) = connected {
                        actions.push(action(&mut view, &cli, device, Control::Power { before }));
                    }
                    if connected == Some(true) {
                        if let Ok(raw) = cli.get("resolution", device).await {
                            if !raw.is_empty() {
                                details.push(raw.chars().take(80).collect());
                            }
                        }
                        if let Ok(before) =
                            cli.get("pip", device).await.and_then(|raw| state_on(&raw))
                        {
                            actions.push(action(&mut view, &cli, device, Control::Pip { before }));
                        }
                        for level in [Level::Brightness, Level::Contrast] {
                            if let Ok(before) = cli
                                .get(level.key(), device)
                                .await
                                .and_then(|raw| level.parse(&raw))
                            {
                                let (min, max) = level.bounds();
                                let increment = level.increment(state);
                                for desired in
                                    [(before + increment).min(max), (before - increment).max(min)]
                                {
                                    if desired != before {
                                        actions.push(action(
                                            &mut view,
                                            &cli,
                                            device,
                                            Control::Adjust {
                                                level,
                                                before,
                                                desired,
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                        actions.push(view.action(
                            "Change Resolution",
                            json!(Route::Resolutions {
                                cli: cli.clone(),
                                device: device.clone()
                            }),
                        ));
                        actions.push(view.action(
                            "Change Input Source",
                            json!(Route::Inputs {
                                cli: cli.clone(),
                                device: device.clone()
                            }),
                        ));
                    }
                } else {
                    details.push("Display identity unverified".into());
                }
                actions.push(settings.clone());
                group.push(row(
                    &device.tag.to_string(),
                    &device.name,
                    &details.join(" · "),
                    actions,
                ));
            }
            if !group.is_empty() {
                rows.push(section(label, group));
            }
        }
        if rows.is_empty() {
            rows.push(empty(
                "No Matching Displays",
                "Check BetterDisplay integration or change the search.",
                vec![settings],
            ));
        }
        if let Some(notice) = notice {
            rows.insert(0, row("notice", notice, "", Vec::new()));
        }
    }
    let root = list(state, "Search displays and options", rows);
    Ok(view.finish(state, &title, root))
}
