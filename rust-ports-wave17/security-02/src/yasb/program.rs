use crate::kit::{self, After, App, Call, Fault, Page, View};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::{Output, Stdio},
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const HOME: &str = "https://github.com/amnweb/yasb";
const RELEASES: &str = "https://github.com/amnweb/yasb/releases/latest";
const HIDDEN: u32 = 0x0800_0000;

/// The folders that can hold the program: those of PATH, then the one its installer uses.
#[cfg(not(feature = "fixture-network"))]
fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let installed = std::env::var_os("ProgramFiles").map(|folder| PathBuf::from(folder).join("YASB"));
    let folders = std::env::split_paths(&path).chain(installed);
    folders.filter(|folder| folder.is_absolute()).map(|folder| folder.join(format!("{name}.exe"))).find(|file| file.is_file())
}

/// Tests only: nothing but the stand-ins of the test can be found.
#[cfg(feature = "fixture-network")]
fn find(name: &str) -> Option<PathBuf> {
    let file = PathBuf::from(std::env::var_os("TEZBAR_PORT_FIXTURE_TOOLS")?).join(format!("{name}.cmd"));
    file.is_file().then_some(file)
}

fn missing() -> Fault {
    Fault::titled("YASB Is Not Installed", format!("Tezbar looked for yasbc.exe in the folders of PATH and in Program Files. Get YASB from {HOME}, then try again."))
}

/// Runs `yasbc` with a list of arguments and gives back what it printed.
async fn yasbc(arguments: &[&str]) -> Result<String, Fault> {
    judge(&run(arguments).await?)
}

async fn run(arguments: &[&str]) -> Result<Output, Fault> {
    let program = find("yasbc").ok_or_else(missing)?;
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).creation_flags(HIDDEN);
    // Printing to a pipe, Python would otherwise fail on names outside the system's code page.
    command.env("PYTHONIOENCODING", "utf-8");
    let done = tokio::time::timeout(Duration::from_secs(20), command.output()).await;
    let output = done.map_err(|_| Fault::titled("No Answer", "yasbc did not finish within 20 seconds"))?;
    output.map_err(|error| Fault::titled("YASB Could Not Be Run", error.to_string()))
}

/// UTF-8, or else the code page of this Windows: a packed Python program may not follow the
/// request for UTF-8.
fn decode(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP};
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let bytes = bytes.get(..64_000).unwrap_or(bytes);
    let mut wide = vec![0u16; bytes.len()];
    let (length, room) = (i32::try_from(bytes.len()).unwrap_or(0), i32::try_from(wide.len()).unwrap_or(0));
    // SAFETY: both pointers are valid for the lengths given. A code page never makes more UTF-16
    // units than there are bytes; if it did, the call would fail and write nothing beyond `room`.
    let written = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), length, wide.as_mut_ptr(), room) };
    match usize::try_from(written).ok().filter(|written| *written > 0).and_then(|written| wide.get(..written)) {
        Some(wide) => String::from_utf16_lossy(wide),
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// What the program printed, without the codes for colours.
fn printed(bytes: &[u8]) -> String {
    let raw = decode(bytes);
    let mut out = String::new();
    let mut parts = raw.split("\u{1b}[");
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';').get(1..).unwrap_or_default());
    }
    ui::bounded(&out.replace('\r', ""), 64_000).trim().to_owned()
}

fn judge(output: &Output) -> Result<String, Fault> {
    let (said, wrong) = (printed(&output.stdout), printed(&output.stderr));
    let all = format!("{said}\n{wrong}");
    let has = |texts: &[&str]| texts.iter().any(|text| all.contains(text));
    if has(&["Pipe not found", "YASB is not running"]) {
        return Err(Fault::titled("YASB Is Not Running", "Start it first."));
    }
    let refused = ["Failed to", "Error:", "error:", "Error ", "unexpected response"];
    let line = all.lines().map(str::trim).find(|line| refused.iter().any(|word| line.contains(word)));
    if output.status.success() && line.is_none() {
        return Ok(said);
    }
    let line = line.or_else(|| all.lines().map(str::trim).rfind(|line| !line.is_empty())).unwrap_or("yasbc gave no reason");
    Err(Fault::titled("YASB Refused", ui::clean_line(line, 300)))
}

/// A name of a screen or a widget as one argument that `yasbc` cannot take for an option.
fn name<'a>(call: &Call<'a>, argument: &str, what: &str) -> Result<&'a str, Fault> {
    let value = ui::text(&call.payload["argumentValues"], argument).trim();
    if value.starts_with('-') || value.len() > 200 || value.contains(|c: char| c.is_control() || c == '"') {
        return Err(Fault::titled("Name Not Valid", format!("This cannot be the name of a {what}")));
    }
    Ok(value)
}

/// `yasbc start` would start the bar inside this extension, and Tezbar ends whatever runs there
/// with the command. So Tezbar opens the program itself.
async fn start(ctx: &ExtensionContext) -> Result<(), Fault> {
    let program = find("yasbc").ok_or_else(missing)?;
    let beside = program.with_file_name(if cfg!(feature = "fixture-network") { "yasb.cmd" } else { "yasb.exe" });
    let bar = Some(beside).filter(|file| file.is_file()).or_else(|| find("yasb")).ok_or_else(missing)?;
    let reply = ctx.host("host.shell.open", json!({"target": bar.to_string_lossy()})).await?;
    ui::checked(reply, "Tezbar could not start YASB")?;
    Ok(())
}

/// `yasbc update` asks before it installs, in the terminal. Without a terminal it ends there, so
/// it tells whether there is a new version and nothing is installed.
fn updated(output: &Output) -> Result<String, Fault> {
    let said = printed(&output.stdout);
    if said.contains("already up to date") {
        return Ok("YASB is up to date".into());
    }
    if let Some(found) = said.lines().find_map(|line| line.trim().strip_prefix("Found YASB Reborn ")) {
        return Ok(format!("{FOUND}: {}. Run “yasbc update” in a terminal, or use the page that opens.", ui::clean_line(found, 60)));
    }
    judge(output)?;
    Err(Fault::titled("No Answer", "yasbc did not say whether there is a new version"))
}

const FOUND: &str = "A new version of YASB is available";

async fn act(call: Call<'_>, command: &str) -> Result<String, Fault> {
    let bar = |command: &'static str, done: &'static str| async move {
        let screen = name(&call, "screen", "screen")?;
        let arguments = if screen.is_empty() { vec![command] } else { vec![command, "--screen", screen] };
        yasbc(&arguments).await.map(|_| done.to_owned())
    };
    match command {
        "start" => start(call.ctx).await.map(|()| "Starting YASB".into()),
        "stop" => yasbc(&["stop"]).await.map(|_| "YASB stopped".into()),
        "reload" => yasbc(&["reload"]).await.map(|_| "YASB reloaded".into()),
        "update" => updated(&run(&["update"]).await?),
        "enable-autostart" => yasbc(&["enable-autostart"]).await.map(|_| "YASB starts with Windows".into()),
        "disable-autostart" => yasbc(&["disable-autostart"]).await.map(|_| "YASB no longer starts with Windows".into()),
        "show-bar" => bar("show-bar", "Bar shown").await,
        "hide-bar" => bar("hide-bar", "Bar hidden").await,
        "toggle-bar" => bar("toggle-bar", "Bar shown or hidden").await,
        "toggle-widget" => {
            let (widget, screen) = (name(&call, "widget", "widget")?, name(&call, "screen", "screen")?);
            if widget.is_empty() {
                return Err(Fault::titled("Widget Needed", "Type the name of the widget"));
            }
            let arguments = if screen.is_empty() { vec!["toggle-widget", widget] } else { vec!["toggle-widget", "--screen", screen, widget] };
            match yasbc(&arguments).await {
                Err(fault) if fault.title == "YASB Refused" && ["invalid choice", "unrecognized", "unknown command"].iter().any(|word| fault.message.to_lowercase().contains(word)) => {
                    Err(Fault::titled("Not Offered by This YASB", "The toggle-widget command exists only in some versions of YASB, such as 1.8.0 to 1.8.7."))
                }
                done => done.map(|_| "Widget shown or hidden".into()),
            }
        }
        _ => Err("Unknown command".into()),
    }
}

const PROPERTIES: [&str; 7] = ["Name", "Resolution", "Position", "Primary", "Scale Factor", "Manufacturer", "Model"];

/// One list of values per monitor, in the order of `PROPERTIES`.
fn monitors(printed: &str) -> Vec<Vec<String>> {
    let mut all: Vec<Vec<String>> = vec![];
    for line in printed.lines() {
        let Some((key, value)) = line.trim().split_once(':') else { continue };
        if key.starts_with("Monitor ") {
            all.push(vec![String::new(); PROPERTIES.len()]);
        }
        let place = PROPERTIES.iter().position(|name| *name == key.trim());
        if let Some(slot) = place.and_then(|place| all.last_mut()?.get_mut(place)) {
            *slot = ui::clean_line(value, 200);
        }
    }
    all
}

fn describe(monitors: &[Vec<String>], as_text: bool) -> String {
    let value = |monitor: &Vec<String>, place: usize| monitor.get(place).map(|v| ui::escape_markdown(v)).unwrap_or_default();
    let mut out = String::new();
    if as_text {
        for (number, monitor) in monitors.iter().enumerate() {
            out.push_str(&format!("### Monitor {}\n\n", number + 1));
            for (place, name) in PROPERTIES.iter().enumerate().filter(|(place, _)| !value(monitor, *place).is_empty()) {
                out.push_str(&format!("- **{name}:** {}\n", value(monitor, place)));
            }
            out.push('\n');
        }
        return out;
    }
    let row = |first: &str, cells: Vec<String>| format!("| {first} | {} |\n", cells.join(" | "));
    out.push_str(&row("Property", (1..=monitors.len()).map(|n| format!("Monitor {n}")).collect()));
    out.push_str(&row("---", vec!["---".into(); monitors.len()]));
    for (place, name) in PROPERTIES.iter().enumerate() {
        out.push_str(&row(name, monitors.iter().map(|monitor| value(monitor, place)).collect()));
    }
    out
}

/// The two commands with a page.
struct Report(bool);

impl App for Report {
    fn home(&self, _: Call) -> Value {
        json!({})
    }

    async fn load(&self, _: Call<'_>, screen: &mut Value) -> Result<(), Fault> {
        let said = yasbc(&[if self.0 { "--version" } else { "monitor-information" }]).await?;
        if !self.0 && monitors(&said).is_empty() {
            return Err(Fault::titled("No Monitors", "YASB printed nothing about monitors"));
        }
        screen["said"] = json!(said);
        Ok(())
    }

    fn draw(&self, call: Call, screen: &Value, view: &mut View) -> Page {
        let said = ui::text(screen, "said");
        let (title, page) = if self.0 {
            let lines: Vec<String> = said.lines().map(ui::escape_markdown).collect();
            ("YASB Version", format!("# YASB Version\n\n{}", lines.join("  \n")))
        } else {
            // The table is the default, as in the original.
            ("Monitor Information", describe(&monitors(said), ui::text(&call.payload["argumentValues"], "display") == "text"))
        };
        let actions = vec![view.action("Copy", "copy", said), kit::refresh(view)];
        Page::new(title, kit::detail(&page, vec![], actions))
    }

    async fn act(&self, _: Call<'_>, _: &str, _: Value, _: &mut Value) -> Result<After, Fault> {
        Ok(After::Stay)
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if command == "version" || command == "monitor-information" {
        return kit::serve(&Report(command == "version"), ctx, op, payload, state).await;
    }
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let done = act(Call { ctx, payload }, command).await?;
    if done.starts_with(FOUND) {
        ui::open_url(ctx, RELEASES).await?;
    }
    Ok(sdk::no_view(&done))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::ExitStatusExt;

    const PRINTED: &str = "\u{1b}[4mMonitor 1:\u{1b}[0m\r\n  Name: \\\\.\\DISPLAY1\r\n  Resolution: 2560x1440\r\n  Position: (0,0) to (2560,1440)\r\n  Primary: Yes\r\n  Scale Factor: 1.25\r\n  Manufacturer: Экран|1\r\n  Model: Unknown\r\n\r\n\u{1b}[4mMonitor 2:\u{1b}[0m\r\n  Name: B\r\n  Primary: No\r\n";

    fn output(code: u32, stdout: &str, stderr: &str) -> Output {
        Output { status: ExitStatusExt::from_raw(code), stdout: stdout.into(), stderr: stderr.into() }
    }

    #[test]
    fn monitors_are_read_from_the_printed_text() {
        let found = monitors(&printed(PRINTED.as_bytes()));
        assert_eq!(found[0], ["\\\\.\\DISPLAY1", "2560x1440", "(0,0) to (2560,1440)", "Yes", "1.25", "Экран|1", "Unknown"]);
        assert_eq!(found[1], ["B", "", "", "No", "", "", ""]);
        let table = describe(&found, false);
        assert!(table.contains("| Primary | Yes | No |") && table.contains("Экран\\|1"), "{table}");
        let text = describe(&found, true);
        assert!(text.contains("### Monitor 2\n\n- **Name:** B\n- **Primary:** No\n"), "{text}");
        assert!(monitors("nothing: here").is_empty());
    }

    #[test]
    fn other_code_pages_are_read() {
        use windows_sys::Win32::Globalization::GetACP;
        assert_eq!(decode("Экран".as_bytes()), "Экран");
        // SAFETY: it has no arguments and only reads a setting.
        let page = unsafe { GetACP() };
        let read = decode(b"Name: \xdd\xea\xf0\xe0\xed");
        assert!(read.starts_with("Name: "), "{read}");
        match page {
            1251 => assert_eq!(read, "Name: Экран"),
            1252 => assert_eq!(read, "Name: Ýêðàí"),
            _ => {}
        }
    }

    #[test]
    fn what_is_printed_decides() {
        assert_eq!(judge(&output(0, "Reload YASB...\r\n", "")).as_deref(), Ok("Reload YASB..."));
        for said in ["Failed to connect to YASB. Pipe not found. It may not be running.", "YASB is not running. Reload aborted."] {
            assert_eq!(judge(&output(0, said, "")).unwrap_err().title, "YASB Is Not Running");
        }
        assert!(judge(&output(0, "Failed to add yasb to startup: x", "")).is_err());
        assert_eq!(judge(&output(2, "", "usage\n\u{1b}[91mError:\u{1b}[0m invalid choice: 'toggle-widget'\n")).unwrap_err().message, "Error: invalid choice: 'toggle-widget'");
        assert_eq!(judge(&output(1, "", "")).unwrap_err().message, "yasbc gave no reason");
        assert_eq!(judge(&output(2, "", "error: invalid choice: 'x'\n\nUsage: yasbc\n")).unwrap_err().message, "error: invalid choice: 'x'");
    }

    #[test]
    fn an_update_is_only_reported() {
        let ask = "Checking for updates...\r\nCurrent version 2.0.0\r\nFound \u{1b}[96mYASB Reborn\u{1b}[0m Version 2.1.0\r\n\r\nDo you want to continue with the update? (Y/n): \r\nFailed to check for updates: EOF when reading a line\r\n";
        assert!(updated(&output(1, ask, "")).unwrap().starts_with("A new version of YASB is available: Version 2.1.0."));
        assert_eq!(updated(&output(0, "YASB Reborn is already up to date (v2.1.0).", "")).as_deref(), Ok("YASB is up to date"));
        let offline = "Checking for updates...\r\nFailed to check for updates: UNEXPECTED_EOF_WHILE_READING";
        assert!(updated(&output(1, offline, "")).unwrap_err().message.contains("Failed to check"));
        assert!(updated(&output(0, "", "")).is_err());
    }
}
