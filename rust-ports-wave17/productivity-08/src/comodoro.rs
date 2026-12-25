//! The timer of the Comodoro command line program: its status in the menu bar, start and stop.
//!
//! The program changed its command line in version 1. Today it is `comodoro get tcp -a work`, before
//! it was `comodoro timer get work tcp`. Neither form does anything in the other version except
//! ending with a usage error (exit code 2), so the old one is tried after that and only then.
use crate::{kit::{self, text}, tray::{self, Menu, Wish}};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, process::{Output, Stdio}, time::Duration};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

pub struct Status;

struct Setup {
    program: PathBuf,
    preset: String,
    protocol: String,
}

/// The names the program itself uses for the ways to reach its server.
fn protocol(raw: &str) -> String {
    ui::clean_line(raw, 100).to_lowercase()
}

/// A value that the program would take for an option is refused.
fn plain(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-')
}

impl Setup {
    fn read(preferences: &Value) -> Result<Self, String> {
        let typed = text(preferences, "binaryPath").trim().trim_matches('"');
        let typed = if typed.is_empty() { "comodoro" } else { typed };
        let program = find(typed).ok_or_else(|| format!("{} was not found. Install Comodoro or set its path in the settings.", ui::clean_line(typed, 200)))?;
        let (preset, protocol) = (ui::clean_line(text(preferences, "preset"), 200), protocol(text(preferences, "protocol")));
        if !plain(&preset) || !plain(&protocol) {
            return Err("Set the preset and the protocol of Comodoro in the settings.".into());
        }
        Ok(Self { program, preset, protocol })
    }

    fn arguments(&self, verb: &str, old: bool) -> Vec<String> {
        let (preset, protocol) = (self.preset.as_str(), self.protocol.as_str());
        let words = if old { vec!["timer", verb, preset, protocol] } else { vec![verb, protocol, "--account", preset] };
        words.into_iter().map(str::to_owned).collect()
    }

    /// Runs one command and answers with what it printed.
    async fn run(&self, verb: &str) -> Result<String, String> {
        let mut output = start(&self.program, self.arguments(verb, false)).await?;
        if output.status.code() == Some(2) {
            let old = start(&self.program, self.arguments(verb, true)).await?;
            // If that is no command either, the first complaint is the useful one.
            if old.status.code() != Some(2) {
                output = old;
            }
        }
        if output.status.success() {
            return Ok(ui::clean_line(&String::from_utf8_lossy(&output.stdout), 200));
        }
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        let said = complaint(&said);
        Err(if said.is_empty() { "Comodoro stopped with an error.".into() } else { said })
    }
}

/// The first line that says something, without colours.
fn complaint(stderr: &str) -> String {
    let mut plain = String::new();
    let mut letters = stderr.chars();
    while let Some(letter) = letters.next() {
        if letter != '\u{1b}' {
            plain.push(letter);
        } else if letters.next() == Some('[') {
            letters.by_ref().find(|c| c.is_ascii_alphabetic());
        }
    }
    let line = plain.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    kit::clip(line, 200)
}

/// A child process that never flashes a console and ends with its handle.
async fn start(program: &Path, arguments: Vec<String>) -> Result<Output, String> {
    let mut command = tokio::process::Command::new(program);
    command.args(arguments).kill_on_drop(true).stdin(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .map_err(|_| "Comodoro did not answer. Check that its server is running.")?
        .map_err(|_| "Comodoro could not be started. Check its path in the settings.".into())
}

/// A program by its full path, or by its name on the PATH and where package managers put it.
fn find(typed: &str) -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    let path = match typed.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(typed),
    };
    if path.is_absolute() {
        return path.is_file().then_some(path);
    }
    if typed.contains(['/', '\\']) {
        return None;
    }
    let usual: Vec<PathBuf> = if cfg!(feature = "fixture-network") {
        vec![]
    } else if cfg!(windows) {
        vec![home.join("scoop/shims"), home.join(".cargo/bin"), home.join("AppData/Local/Microsoft/WinGet/Links")]
    } else {
        let fixed = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from);
        fixed.into_iter().chain([home.join(".local/bin"), home.join(".cargo/bin"), home.join(".nix-profile/bin")]).collect()
    };
    // A file without an ending is no program on Windows, unless the user typed the ending.
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ""] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain(usual)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| endings.iter().map(move |end| folder.join(format!("{typed}{end}"))))
        .find(|candidate| candidate.is_file())
}

impl tray::Source for Status {
    const KEY: &'static str = "get";
    const NAME: &'static str = "Comodoro";
    const EVERY: Duration = Duration::from_secs(30);

    async fn build(_ctx: &ExtensionContext, wish: &Wish) -> Result<Option<Menu>, String> {
        let mut menu = Menu::named(Self::NAME);
        let result = match Setup::read(&wish.preferences) {
            Ok(setup) => setup.run("get").await,
            Err(why) => {
                menu.title = "Unknown".into();
                menu.label(&why);
                return Ok(Some(menu));
            }
        };
        match result {
            Ok(status) => {
                menu.title = if status.is_empty() { "-".into() } else { status };
                menu.label(&menu.title.clone());
            }
            Err(why) => {
                menu.title = "-".into();
                menu.label(&why);
            }
        }
        menu.action("Start", json!({"run": "start"}));
        menu.action("Stop", json!({"run": "stop"}));
        Ok(Some(menu))
    }

    async fn clicked(_ctx: &ExtensionContext, wish: &Wish, data: &Value) -> Result<(), String> {
        match text(data, "run") {
            verb @ ("start" | "stop") => Setup::read(&wish.preferences)?.run(verb).await.map(|_| ()),
            _ => Ok(()),
        }
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    let wish = Wish { access: Value::Null, preferences: payload["preferences"].clone() };
    let done = match command {
        "get" => return tray::enable::<Status>(ctx, wish).await,
        "start" => "Started",
        "stop" => "Stopped",
        _ => return Err("Unknown command".into()),
    };
    Setup::read(&wish.preferences)?.run(command).await.map_err(|why| format!("Failed to {command}: {why}"))?;
    tray::follow(ctx, wish).await?;
    tray::wake();
    Ok(sdk::no_view(done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_command_lines_are_lists_of_words() {
        let setup = Setup { program: "comodoro".into(), preset: "моя работа; rm".into(), protocol: protocol(" TCP ") };
        assert_eq!(setup.arguments("get", false), ["get", "tcp", "--account", "моя работа; rm"]);
        assert_eq!(setup.arguments("stop", true), ["timer", "stop", "моя работа; rm", "tcp"]);
        assert!(!plain("--config") && !plain("") && plain("work"));
    }

    #[test]
    fn a_complaint_is_one_plain_line() {
        assert_eq!(complaint("\n\u{1b}[1;31merror:\u{1b}[0m cannot connect 🎵\nmore"), "error: cannot connect 🎵");
        assert_eq!(complaint(""), "");
        assert_eq!(complaint(&"я".repeat(1000)).chars().count(), 200);
    }

    #[test]
    fn only_a_name_or_a_full_path_is_a_program() {
        assert_eq!(find("no-such-program-тест"), None);
        assert_eq!(find("folder/comodoro"), None);
        let file = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(find(&file.path().to_string_lossy()).as_deref(), Some(file.path()));
    }
}
