//! Commands for an Android device through `adb` from the Android SDK.
use crate::{kit, places, process::Call};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const STORE: &str = "app";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

struct Device<'a> {
    ctx: &'a ExtensionContext,
    adb: &'a Path,
    serial: String,
}

fn adb(preferences: &Value) -> Result<PathBuf, String> {
    let sdk = places::expand(ui::text(preferences, "androidSDK"));
    let path = sdk.join("platform-tools").join(if cfg!(windows) { "adb.exe" } else { "adb" });
    if sdk.is_absolute() && path.is_file() {
        return Ok(path);
    }
    Err(format!("adb was not found at {}. Set the Android SDK folder in the extension settings.", path.display()))
}

async fn run(adb: &Path, args: &[&str], seconds: u64) -> Result<String, String> {
    let done = Call::new(adb, args).seconds(seconds).run().await?;
    let text = done.text();
    match complaint(&text) {
        Some(reason) => Err(reason),
        None if done.success => Ok(text),
        None => Err(format!("adb: {}", done.reason())),
    }
}

/// Android tools often report a failure in ordinary output and still exit with 0.
fn complaint(text: &str) -> Option<String> {
    let bad = |line: &&str| {
        ["Error", "error:", "Failure", "Failed", "Exception", "java.lang.", "cmd: Can't find"].iter().any(|start| line.starts_with(start))
            || line.contains("SecurityException")
    };
    text.lines().map(str::trim).find(bad).map(|line| format!("The device answered: {}", ui::clean_line(line, 300)))
}

/// Starts adb's background server. On Windows it must not belong to this extension, because
/// Tezbar would end it, and with it every other use of adb, soon after the command.
async fn start_server(adb: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let mut launch = crate::detached::Launch::new(adb, ["start-server"]);
        launch.console = false;
        if launch.wait(Some(std::time::Duration::from_secs(20))).await == Ok(Some(0)) {
            return Ok(());
        }
    }
    run(adb, &["start-server"], 20).await.map(|_| ())
}

/// The serial number of the first device that is ready.
fn first_device(list: &str) -> Result<String, String> {
    let devices = list.lines().filter(|l| !l.starts_with(['*', ' ']) && !l.starts_with("List of")).filter_map(|l| l.split_once('\t'));
    let mut problem = None;
    for (serial, state) in devices {
        match state.trim() {
            "device" => return Ok(serial.to_owned()),
            "unauthorized" => problem = Some("Allow USB debugging on the device, then try again"),
            "offline" => problem = problem.or(Some("The device is offline. Reconnect it, then try again")),
            _ => {}
        }
    }
    Err(problem.unwrap_or("No Android device is connected").into())
}

/// A value for the device's shell, which sees it as one word.
fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn is_app_id(id: &str) -> bool {
    id.len() <= 255 && id.split('.').count() > 1 && id.split('.').all(|part| {
        part.starts_with(|c: char| c.is_ascii_alphabetic()) && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// A link with a scheme, such as `https://…` or `yourapp://…`.
fn is_link(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once("://") else { return false };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        && url.len() <= 8000
        && !url.contains(char::is_control)
}

/// `input text` commands that type this text. The tool turns `%s` into a space, so a real `%s`
/// has to be typed in two goes.
fn typing(text: &str) -> Result<Vec<String>, String> {
    if text.is_empty() {
        return Err("Type some text first".into());
    }
    if text.len() > 2000 {
        return Err("Send at most 2000 characters at once".into());
    }
    if !text.chars().all(|c| (' '..='~').contains(&c)) {
        return Err("Android can only type plain Latin letters, digits and symbols this way".into());
    }
    let mut parts: Vec<String> = vec![];
    for (index, piece) in text.split("%s").enumerate() {
        if index > 0 {
            if let Some(last) = parts.last_mut() {
                last.push('%');
            }
        }
        parts.push(if index > 0 { format!("s{piece}") } else { piece.to_owned() });
    }
    Ok(parts.iter().filter(|p| !p.is_empty()).map(|p| format!("input text {}", quoted(&p.replace(' ', "%s")))).collect())
}

fn factor(arguments: &Value, least: f64, most: f64) -> Result<f64, String> {
    let typed = ui::text(arguments, "factor").trim().replace(',', ".");
    let number = typed.parse::<f64>().ok().filter(|n| (least..=most).contains(n));
    number.ok_or_else(|| format!("Type a number from {least} to {most}"))
}

/// The density for a size factor: 1 is the usual one, 2 and 3 add 50 and 100, and values below 1
/// make everything smaller, down to 89 % at 0.5.
fn density(physical: f64, factor: f64) -> u32 {
    let wanted = if factor >= 1.0 { physical + 50.0 * (factor - 1.0) } else { physical * (1.0 - 0.22 * (1.0 - factor)) };
    wanted.round() as u32
}

/// The activity (or window) in front, from `dumpsys window`.
fn activity(text: &str) -> Option<String> {
    let inside = |line: &str| {
        let (_, record) = line.split_once('{')?;
        let record = record.split('}').next()?;
        let word = record.split_whitespace().find(|w| w.contains('/')).or_else(|| record.split_whitespace().nth(2))?;
        Some(word.split_once('/').map_or(word, |(_, activity)| activity).to_owned())
    };
    let find = |key: &str| text.lines().filter(|l| l.contains(key)).find_map(inside);
    find("mCurrentFocus=").or_else(|| find("mFocusedApp=")).filter(|name| !name.is_empty())
}

fn save_picture(picture: &[u8]) -> Result<PathBuf, String> {
    let folder = places::home().join("Pictures").join("adb-screenshots");
    std::fs::create_dir_all(&folder).map_err(|e| format!("The folder for screenshots cannot be made: {e}"))?;
    let time = chrono::Local::now().format("%d-%m-%Y-%H-%M-%S").to_string();
    for turn in 1..100 {
        let name = if turn == 1 { format!("{time}.png") } else { format!("{time}-{turn}.png") };
        let path = folder.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                return std::io::Write::write_all(&mut file, picture).map(|()| path).map_err(|e| format!("The screenshot was not saved: {e}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("The screenshot was not saved: {e}")),
        }
    }
    Err("The screenshot was not saved".into())
}

impl<'a> Device<'a> {
    async fn connect(ctx: &'a ExtensionContext, adb: &'a Path) -> Result<Self, String> {
        start_server(adb).await?;
        let list = Call::new(adb, ["devices"]).run().await?;
        if !list.success {
            return Err(format!("adb: {}", list.reason()));
        }
        Ok(Self { ctx, adb, serial: first_device(&list.text())? })
    }

    /// Runs one line in the device's shell. Everything variable in it is checked or quoted.
    async fn shell(&self, line: &str) -> Result<String, String> {
        run(self.adb, &["-s", &self.serial, "shell", line], 20).await.map(|text| text.trim().to_owned())
    }

    async fn screenshot(&self) -> Result<String, String> {
        let call = Call::new(self.adb, ["-s", self.serial.as_str(), "exec-out", "screencap", "-p"]);
        let done = call.seconds(60).keep(128 * 1024 * 1024).run().await?;
        // Devices with several screens print a warning before the picture.
        let start = done.stdout.windows(PNG.len()).position(|bytes| bytes == PNG);
        let Some(start) = start.filter(|_| done.success) else {
            return Err(if done.success { "The device sent no picture".into() } else { format!("adb: {}", done.reason()) });
        };
        let picture = done.stdout.get(start..).unwrap_or_default().to_vec();
        let path = kit::blocking(move || save_picture(&picture)).await??;
        let shown = path.display().to_string();
        Ok(match kit::effect(self.ctx, "host.clipboard.writeFiles", json!({"paths": [shown]})).await {
            Ok(_) => format!("Saved and copied: {shown}"),
            Err(_) => format!("Saved, but not copied: {shown}"),
        })
    }

    async fn set_density(&self, factor: f64) -> Result<u32, String> {
        let known = self.shell("wm density").await?;
        let physical = known.lines().find_map(|l| l.trim().strip_prefix("Physical density:")?.trim().parse::<f64>().ok());
        let physical = physical.filter(|p| *p > 0.0).ok_or("The device did not say its display density")?;
        let wanted = density(physical, factor);
        self.shell(&if factor == 1.0 { "wm density reset".into() } else { format!("wm density {wanted}") }).await?;
        Ok(wanted)
    }

    async fn set_font(&self, factor: f64) -> Result<(), String> {
        self.shell(&format!("settings put system font_scale {factor}")).await.map(|_| ())
    }

    /// Commands about one app. `None` when the person says no.
    async fn app(&self, command: &str, typed: &str) -> Result<Option<String>, String> {
        let mut id = typed.trim().to_owned();
        if id.is_empty() {
            id = ui::text(&sdk::read_store(self.ctx, STORE).await?, "id").to_owned();
        }
        if id.is_empty() {
            return Err("Type an app id such as com.vendor.app".into());
        }
        if !is_app_id(&id) {
            return Err(format!("{} is not an app id such as com.vendor.app", ui::clean_line(&id, 100)));
        }
        let known = Call::new(self.adb, ["-s", self.serial.as_str(), "shell", &format!("pm path {id}")]).run().await?;
        if !known.text().contains("package:") {
            return Err(format!("{id} is not installed on the device"));
        }
        let remembered = id.clone();
        sdk::update_store(self.ctx, STORE, move |store| {
            store["id"] = json!(remembered);
            Ok(())
        })
        .await?;
        let (title, detail, button) = match command {
            "adb-uninstall" => (format!("Uninstall {id}?"), "The app and its data are removed from the device.", "Uninstall"),
            "adb-clear-app-data" => (format!("Clear all data of {id}?"), "Its files, settings and sign-ins on the device are lost.", "Clear Data"),
            "adb-force-stop" => (format!("Force stop {id}?"), "Unsaved work in the app is lost.", "Force Stop"),
            _ => (format!("Kill {id} in the background?"), "The Home screen opens first, then Android ends the app's process.", "Kill"),
        };
        if !kit::confirm(self.ctx, &title, detail, button).await? {
            return Ok(None);
        }
        Ok(Some(match command {
            "adb-uninstall" => {
                let text = run(self.adb, &["-s", &self.serial, "uninstall", &id], 60).await?;
                if !text.contains("Success") {
                    return Err(format!("{id} was not uninstalled: {}", ui::clean_line(&text, 200)));
                }
                format!("Uninstalled {id}")
            }
            "adb-clear-app-data" => {
                let text = self.shell(&format!("pm clear {id}")).await?;
                if !text.contains("Success") {
                    return Err(format!("The data was not cleared: {}", ui::clean_line(&text, 200)));
                }
                format!("Cleared the data of {id}")
            }
            "adb-force-stop" => {
                self.shell(&format!("am force-stop {id}")).await?;
                format!("Stopped {id}")
            }
            _ => {
                self.shell("input keyevent 3").await?;
                // Android only ends an app this way once it has moved to the background.
                self.ctx_pause().await?;
                self.shell(&format!("am kill {id}")).await?;
                format!("Killed {id} in the background")
            }
        }))
    }

    async fn ctx_pause(&self) -> Result<(), String> {
        tokio::select! {
            () = self.ctx.cancelled() => Err("Cancelled".into()),
            () = tokio::time::sleep(std::time::Duration::from_secs(2)) => Ok(()),
        }
    }

    async fn perform(&self, command: &str, arguments: &Value) -> Result<Option<String>, String> {
        Ok(Some(match command {
            "adb-current-activity" => {
                let text = self.shell("dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'").await?;
                let name = activity(&text).ok_or("No activity is in front. Unlock the device and try again.")?;
                ui::checked(sdk::copy(self.ctx, &name).await?, "The activity name was not copied")?;
                format!("Copied {name}")
            }
            "adb-screenshots" => self.screenshot().await?,
            "adb-open-locale-settings" => {
                self.shell("am start -a android.settings.LOCALE_SETTINGS").await?;
                "Language settings opened on the device".into()
            }
            "adb-open-developer-settings" => {
                self.shell("am start -a android.settings.APPLICATION_DEVELOPMENT_SETTINGS").await?;
                "Developer settings opened on the device".into()
            }
            "adb-toggle-layout-bounds" => {
                let on = self.shell("getprop debug.layout").await? != "true";
                self.shell(&format!("setprop debug.layout {on}")).await?;
                // Asks running apps to read the property again.
                self.shell("service call activity 1599295570").await?;
                format!("Layout bounds are {}", if on { "shown" } else { "hidden" })
            }
            "adb-wifi" => {
                // 2 means "on although airplane mode is on".
                let on = matches!(self.shell("settings get global wifi_on").await?.as_str(), "1" | "2");
                self.shell(if on { "svc wifi disable" } else { "svc wifi enable" }).await?;
                format!("Wi-Fi turned {}", if on { "off" } else { "on" })
            }
            "adb-airplane" => {
                let on = self.shell("settings get global airplane_mode_on").await? == "1";
                self.shell(&format!("cmd connectivity airplane-mode {}", if on { "disable" } else { "enable" })).await?;
                format!("Airplane mode turned {}", if on { "off" } else { "on" })
            }
            "adb-dark-mode" => {
                let (mode, text) = match self.shell("settings get secure ui_night_mode").await?.as_str() {
                    "0" | "1" | "null" | "" => ("yes", "Dark mode turned on"),
                    "2" => ("no", "Dark mode turned off"),
                    _ => ("auto", "Dark mode set to automatic"),
                };
                self.shell(&format!("cmd uimode night {mode}")).await?;
                text.into()
            }
            "adb-font-size" => {
                let factor = factor(arguments, 0.5, 3.0)?;
                self.set_font(factor).await?;
                format!("Font size set to {factor}")
            }
            "adb-display-size" => format!("Display density set to {}", self.set_density(factor(arguments, 0.5, 3.0)?).await?),
            "adb-large-font-display" => {
                self.set_font(1.3).await?;
                format!("Font size set to 1.3 and display density to {}", self.set_density(3.0).await?)
            }
            "adb-reset-font-display" => {
                self.set_font(1.0).await?;
                self.set_density(1.0).await?;
                "Font and display size are back to normal".into()
            }
            "adb-animation-scale" => {
                let factor = factor(arguments, 0.0, 10.0)?;
                self.shell(&format!("settings put global window_animation_scale {factor}")).await?;
                format!("Animation scale set to {factor}")
            }
            "adb-open-url" => {
                let url = ui::text(arguments, "url").trim();
                self.shell(&format!("am start -a android.intent.action.VIEW -d {}", quoted(url))).await?;
                "Link opened on the device".into()
            }
            "adb-write" => {
                for line in typing(ui::text(arguments, "text"))? {
                    self.shell(&line).await?;
                }
                "Text typed on the device".into()
            }
            _ => return self.app(command, ui::text(arguments, "appId")).await,
        }))
    }
}

/// Mistakes in what was typed are reported before the device is touched.
fn check(command: &str, arguments: &Value) -> Result<(), String> {
    match command {
        "adb-font-size" | "adb-display-size" => factor(arguments, 0.5, 3.0).map(|_| ()),
        "adb-animation-scale" => factor(arguments, 0.0, 10.0).map(|_| ()),
        "adb-write" => typing(ui::text(arguments, "text")).map(|_| ()),
        "adb-open-url" if !is_link(ui::text(arguments, "url").trim()) => Err("Type a link such as yourapp://page or https://example.com".into()),
        _ => Ok(()),
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let arguments = &payload["argumentValues"];
    check(command, arguments)?;
    let adb = adb(&payload["preferences"])?;
    if command == "adb-restart" {
        run(&adb, &["kill-server"], 20).await?;
        start_server(&adb).await?;
        return Ok(sdk::no_view("ADB restarted"));
    }
    let device = Device::connect(ctx, &adb).await?;
    let said = device.perform(command, arguments).await?;
    Ok(said.map_or_else(sdk::unchanged, |text| sdk::no_view(&text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_ready_device_is_used() {
        let list = "* daemon started successfully\nList of devices attached\nold\toffline\nemulator-5554\tdevice\nR58\tdevice\n\n";
        assert_eq!(first_device(list).as_deref(), Ok("emulator-5554"));
        assert!(first_device("List of devices attached\nX\tunauthorized\nY\toffline\n").is_err_and(|e| e.contains("Allow USB")));
        assert!(first_device("List of devices attached\n\n").is_err_and(|e| e.contains("No Android")));
        assert!(first_device("").is_err());
    }

    #[test]
    fn text_is_typed_exactly() {
        assert_eq!(typing("it's 5 %").unwrap(), [r"input text 'it'\''s%s5%s%'"]);
        assert_eq!(typing("a%sb").unwrap(), ["input text 'a%'", "input text 'sb'"]);
        assert_eq!(typing("%s").unwrap(), ["input text '%'", "input text 's'"]);
        assert_eq!(typing("$(reboot); x").unwrap(), ["input text '$(reboot);%sx'"]);
        for wrong in ["", "привет", "🚀", "a\nb", &"x".repeat(2001)] {
            assert!(typing(wrong).is_err());
        }
    }

    #[test]
    fn app_ids_and_links_are_checked() {
        for good in ["com.vendor.app", "a.b_1"] {
            assert!(is_app_id(good));
        }
        for wrong in ["", "app", "com..x", ".com.x", "com.x;reboot", "com.x y", "com.я", "com.1x"] {
            assert!(!is_app_id(wrong), "{wrong}");
        }
        assert!(is_link("yourapp://") && is_link("https://e.x/?q='я'"));
        for wrong in ["", "example.com", "://x", "1a://x", "a b://x", "x://\n"] {
            assert!(!is_link(wrong), "{wrong:?}");
        }
        assert_eq!(quoted("a'; reboot; '"), r"'a'\''; reboot; '\'''");
    }

    #[test]
    fn densities_follow_the_factor() {
        assert_eq!([0.5, 1.0, 2.0, 3.0].map(|f| density(420.0, f)), [374, 420, 470, 520]);
        assert_eq!(factor(&json!({"factor": " 1,3 "}), 0.5, 3.0), Ok(1.3));
        for wrong in ["", "NaN", "inf", "9", "-1", "1; reboot"] {
            assert!(factor(&json!({"factor": wrong}), 0.5, 3.0).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_activity_in_front_is_found() {
        assert_eq!(activity("  mCurrentFocus=Window{a1 u0 com.app/com.app.Main}").as_deref(), Some("com.app.Main"));
        let locked = "mCurrentFocus=null\nmFocusedApp=ActivityRecord{b2 u0 com.app/.Main t12}";
        assert_eq!(activity(locked).as_deref(), Some(".Main"));
        assert_eq!(activity("mCurrentFocus=Window{a1 u0 NotificationShade}").as_deref(), Some("NotificationShade"));
        assert_eq!(activity("mCurrentFocus=null"), None);
    }

    #[test]
    fn failures_hidden_in_ordinary_output_are_seen() {
        assert!(complaint("Starting: Intent\nError: Activity not started").is_some());
        assert!(complaint("Failure [DELETE_FAILED]").is_some());
        assert_eq!(complaint("Warning: Activity not started, its current task has been brought to the front\nSuccess"), None);
    }
}
