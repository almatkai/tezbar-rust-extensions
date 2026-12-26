//! Pritunl: connects or disconnects one VPN profile through the command line client of Pritunl.
//! The client only talks to the service of Pritunl, which owns the tunnel. The PIN is typed into the
//! question of the client, because an argument could be read by every other program.
use crate::kit;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

/// How many bytes of the output are kept.
const KEEP: usize = 1024 * 1024;
const CLIENT: &str = if cfg!(windows) { "pritunl-client.exe" } else { "pritunl-client" };

/// The client that belongs to the chosen application.
fn beside(chosen: &Path) -> PathBuf {
    if chosen.file_name().is_some_and(|name| name.eq_ignore_ascii_case(CLIENT)) {
        return chosen.into();
    }
    if cfg!(windows) {
        let is_program = chosen.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
        return if is_program { chosen.with_file_name(CLIENT) } else { chosen.join(CLIENT) };
    }
    chosen.join("Contents/Resources").join(CLIENT)
}

/// Where Pritunl puts itself.
fn usual() -> Vec<PathBuf> {
    if cfg!(windows) {
        return ["ProgramFiles(x86)", "ProgramFiles"].iter().filter_map(std::env::var_os).map(|folder| beside(&PathBuf::from(folder).join("Pritunl"))).collect();
    }
    vec![beside(Path::new("/Applications/Pritunl.app"))]
}

/// The setting may hold a path, the name of an application, or an object with either.
fn client(setting: &Value) -> Result<PathBuf, String> {
    let system = if cfg!(windows) { "Windows" } else { "macOS" };
    let chosen = setting.as_str().or(setting["path"].as_str()).or(setting[system].as_str()).unwrap_or_default().trim();
    let chosen = Path::new(chosen);
    let places = if chosen.is_absolute() { vec![beside(chosen)] } else { usual() };
    places.iter().find(|place| place.is_file()).cloned().ok_or_else(|| {
        let place = places.first().map(|place| place.display().to_string()).unwrap_or_default();
        format!("The command line client of Pritunl was not found at {place}. Install Pritunl, or choose the application in the extension settings.")
    })
}

/// A question of the client that waits for an answer.
#[derive(Debug, PartialEq)]
enum Question {
    Name,
    Secret,
}

/// The question at the end of the output, if there is one: `Pin: ` without a line break after it.
fn question(output: &[u8]) -> Option<Question> {
    let start = output.iter().rposition(|byte| matches!(byte, b'\n' | b'\r')).map_or(0, |at| at + 1);
    let line = String::from_utf8_lossy(output.get(start..)?).to_lowercase();
    if !line.ends_with(": ") {
        return None;
    }
    Some(if line.contains("username") { Question::Name } else { Question::Secret })
}

#[derive(Default)]
struct Said {
    success: bool,
    output: Vec<u8>,
    errors: Vec<u8>,
    /// The client asked for more than the PIN.
    more: bool,
}

impl Said {
    /// What the client wrote, on one line and without the PIN.
    fn words(&self, pin: &str) -> String {
        let both = [&self.errors[..], b" ", &self.output[..]].concat();
        let words = kit::line(&String::from_utf8_lossy(&both));
        if pin.is_empty() { words } else { words.replace(pin, "•••") }
    }
}

fn keep(into: &mut Vec<u8>, bytes: &[u8]) {
    into.extend_from_slice(&bytes[..bytes.len().min(KEEP.saturating_sub(into.len()))]);
}

/// Runs the client to its end and answers its questions with `pin`.
async fn run(mut command: Command, pin: Option<&str>, seconds: u64) -> Result<Said, String> {
    command.stdin(if pin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|error| format!("The client of Pritunl could not start: {error}"))?;
    let (mut input, Some(mut output), Some(mut errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return Err("The client of Pritunl could not start".into());
    };
    let work = async {
        let mut said = Said::default();
        let (mut first, mut second) = ([0u8; 4096], [0u8; 4096]);
        let (mut open, mut open_errors, mut answered, mut given) = (true, true, 0, false);
        while open || open_errors {
            tokio::select! {
                read = output.read(&mut first), if open => match read {
                    Ok(count @ 1..) => keep(&mut said.output, &first[..count]),
                    _ => open = false,
                },
                read = errors.read(&mut second), if open_errors => match read {
                    Ok(count @ 1..) => keep(&mut said.errors, &second[..count]),
                    _ => open_errors = false,
                },
            }
            let (Some(pin), Some(input)) = (pin, input.as_mut()) else { continue };
            let answer = match question(said.output.get(answered..).unwrap_or_default()) {
                None => continue,
                Some(Question::Name) => "\n".to_owned(),
                Some(Question::Secret) if !given => {
                    given = true;
                    format!("{pin}\n")
                }
                Some(Question::Secret) => {
                    said.more = true;
                    return Ok(said);
                }
            };
            answered = said.output.len();
            // A client that ended meanwhile says why in its output.
            let _ = input.write_all(answer.as_bytes()).await;
            let _ = input.flush().await;
        }
        said.success = child.wait().await.map_err(|error| error.to_string())?.success();
        Ok(said)
    };
    let late = format!("Pritunl did not answer within {seconds} seconds. Open Pritunl to see whether its service is running.");
    tokio::time::timeout(Duration::from_secs(seconds), work).await.map_err(|_| late)?
}

fn plain(client: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(client);
    command.args(args);
    command
}

/// On macOS the client reads the PIN only from a terminal, which `script` gives it.
fn asking(client: &Path, args: &[&str]) -> Command {
    if cfg!(windows) {
        return plain(client, args);
    }
    let mut command = Command::new("/usr/bin/script");
    command.args(["-q", "/dev/null"]).arg(client).args(args);
    command
}

fn failed(what: &str, words: &str) -> String {
    if words.contains("unknown flag") || words.contains("unknown shorthand flag") {
        return "This version of Pritunl cannot ask for the PIN. Update Pritunl, then try again.".into();
    }
    let words = words.chars().take(300).collect::<String>();
    format!("{what}: {}", if words.is_empty() { "Pritunl gave no reason" } else { &words })
}

/// Whether the profile is connected, or why nobody knows.
fn state(output: &[u8], id: &str) -> Result<bool, String> {
    let list: Value = serde_json::from_slice(output).map_err(|_| "Pritunl sent a list of connections that could not be read")?;
    let list = kit::array(&list);
    if let Some(found) = list.iter().find(|one| one["id"] == id) {
        return Ok(found["status"] != "Disconnected");
    }
    if list.is_empty() {
        return Err("Pritunl has no connections yet. Import a profile in Pritunl first.".into());
    }
    let known: Vec<String> = list.iter().take(5).map(|one| format!("{} ({})", kit::line(&kit::id(&one["id"])), kit::line(kit::text(one, "name")))).collect();
    Err(format!("Pritunl has no connection with the ID in the settings. It knows {}.", known.join(", ")))
}

async fn toggle(payload: &Value) -> CoreResult {
    let id = kit::pref(payload, "connectionId");
    let pin = kit::text(&payload["preferences"], "connectionPin");
    if id.is_empty() || id.len() > 100 || id.starts_with('-') || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err("Enter the ID of a Pritunl connection in the extension settings. It is made of letters and digits.".into());
    }
    if pin.len() > 200 || pin.chars().any(char::is_control) {
        return Err("The PIN in the extension settings holds characters that cannot be typed. Enter it again.".into());
    }
    let client = client(&payload["preferences"]["pritunlApp"])?;
    let list = run(plain(&client, &["list", "-j"]), None, 15).await?;
    if !list.success {
        return Err(failed("Pritunl could not list its connections", &list.words(pin)));
    }
    if state(&list.output, &id)? {
        let said = run(plain(&client, &["stop", &id]), None, 20).await?;
        return if said.success { Ok(sdk::no_view("Pritunl is disconnecting")) } else { Err(failed("Pritunl could not disconnect", &said.words(pin))) };
    }
    let said = if pin.is_empty() { run(plain(&client, &["start", &id]), None, 25).await? } else { run(asking(&client, &["start", &id, "-r"]), Some(pin), 25).await? };
    let words = said.words(pin);
    if said.more {
        return Err("This connection asks for more than a PIN, such as a one-time code. Nothing was started. Connect in Pritunl instead.".into());
    }
    if words.to_lowercase().contains("single sign-on") {
        return Err("This connection needs a sign-in in the browser. Connect in Pritunl instead.".into());
    }
    if !said.success {
        return Err(failed("Pritunl could not connect", &words));
    }
    Ok(sdk::no_view("Pritunl is connecting"))
}

pub async fn handle(_ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, _state: &mut Value) -> CoreResult {
    if op != "extension:run-command" {
        return Ok(sdk::unchanged());
    }
    toggle(payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn questions_are_told_from_other_output() {
        assert_eq!(question(b"Pin: "), Some(Question::Secret));
        assert_eq!(question("Старт\r\nUsername: ".as_bytes()), Some(Question::Name));
        assert_eq!(question(b"Pin: \r\nOne-Time Code: "), Some(Question::Secret));
        for other in ["", "Pin:", "Pin: \n", "Pin: 1234", "Error: bad\n", "\u{fffd}"] {
            assert_eq!(question(other.as_bytes()), None, "{other}");
        }
    }

    #[test]
    fn the_state_needs_the_exact_connection() {
        let list = json!([{"id": "abc", "name": "Work\n", "status": "Disconnected"}, {"id": "abd", "status": "Active for 3 mins"}]).to_string();
        assert_eq!((state(list.as_bytes(), "abc"), state(list.as_bytes(), "abd")), (Ok(false), Ok(true)));
        assert!(state(list.as_bytes(), "ab").unwrap_err().contains("abc (Work)"));
        assert!(state(b"[]", "abc").is_err() && state(b"{", "abc").is_err() && state(b"{}", "abc").is_err());
    }

    #[test]
    fn messages_never_hold_the_pin() {
        let said = Said { output: b"echo 4711\n".to_vec(), errors: b"bad pin 4711".to_vec(), ..Said::default() };
        assert_eq!(said.words("4711"), "bad pin ••• echo •••");
        assert_eq!(failed("No", ""), "No: Pritunl gave no reason");
        assert!(failed("No", "Error: unknown shorthand flag: 'r' in -r").contains("Update Pritunl"));
    }

    #[test]
    fn the_client_stands_beside_the_application() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join(if cfg!(windows) { "Pritunl" } else { "Pritunl.app" });
        let wanted = beside(&app);
        assert!(client(&json!({"path": app})).unwrap_err().contains("was not found"));
        std::fs::create_dir_all(wanted.parent().unwrap()).unwrap();
        std::fs::write(&wanted, b"").unwrap();
        for setting in [json!(app), json!({"path": app}), json!({"name": "Pritunl", "macOS": app, "Windows": app}), json!(wanted)] {
            assert_eq!(client(&setting).as_ref(), Ok(&wanted), "{setting}");
        }
        #[cfg(windows)]
        assert_eq!(client(&json!(app.join("pritunl.exe"))), Ok(wanted));
    }
}
