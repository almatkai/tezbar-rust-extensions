//! Codex Manager: the MCP servers and skills of OpenAI Codex, and a check of both.
//!
//! Nothing is written to `config.toml` before a question about it was answered, and stored keys
//! are never shown or copied.
mod config;
mod doctor;
mod secrets;
mod servers;
mod skills;
mod zipped;

use crate::{files, shared};
use serde_json::{json, Value};
use shared::Step;
use std::{fs::File, io::Read, path::{Path, PathBuf}};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};

/// Larger files are neither shown, copied nor edited.
const LIMIT: u64 = 200_000;
const TRASH: &str = if cfg!(target_os = "macos") { "Trash" } else { "Recycle Bin" };

/// The settings of the extension.
struct Places {
    config: PathBuf,
    skills: PathBuf,
    /// Open files with VS Code.
    code: bool,
    /// Arguments are typed as JSON and not one on each line.
    json: bool,
    backup: bool,
}

impl Places {
    fn read(payload: &Value) -> Result<Self, String> {
        let path = |name: &str, usual: &str, what: &str| {
            let typed = shared::preference(payload, name);
            let found = files::expand(if typed.is_empty() { usual } else { &typed });
            found.ok_or_else(|| format!("The {what} must be a full path. Change it in the settings."))
        };
        Ok(Self {
            config: path("configPath", "~/.codex/config.toml", "path of config.toml")?,
            skills: path("skillsDir", "~/.codex/skills", "skills folder")?,
            code: shared::preference(payload, "editorPreference") == "code",
            json: shared::preference(payload, "argsFormat") == "json",
            backup: payload["preferences"]["createBackup"] != false,
        })
    }
}

fn shown(path: &Path) -> String {
    shared::line(&path.to_string_lossy())
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (screen, title) = match command {
        "mcp-servers" => ("servers", "MCP Servers"),
        "skills" => ("skills", "Skills"),
        _ => ("doctor", "Codex Doctor"),
    };
    let step = shared::step(ctx, op, payload, state, json!({"s": screen, "q": ""})).await?;
    if let Step::Done(reply) = step {
        return Ok(reply);
    }
    let places = match Places::read(payload) {
        Ok(places) => places,
        Err(reason) => return Ok(shared::failed(state, title, &reason)),
    };
    let (verb, data) = match step {
        Step::Verb(verb, data) => (verb, data),
        _ => (String::new(), Value::Null),
    };
    match verb.as_str() {
        "doctor" => shared::effect(ctx, "host.window.launchCommand", json!({"commandName": "doctor"})).await,
        "config" => edit(ctx, &places, &places.config).await,
        "reveal" => shared::effect(ctx, "host.shell.reveal", json!({"path": data})).await,
        "edit" => edit(ctx, &places, Path::new(data.as_str().unwrap_or_default())).await,
        verb => match command {
            "mcp-servers" => servers::act(ctx, payload, &places, state, (verb, &data)).await,
            "skills" => skills::act(ctx, payload, &places, state, (verb, &data)).await,
            _ => doctor::draw(state, &places).await,
        },
    }
}

/// Whether the system opens such a file to show it. A script would be started instead.
fn harmless(path: &Path) -> bool {
    const KINDS: [&str; 17] =
        ["md", "markdown", "txt", "json", "toml", "yaml", "yml", "csv", "xml", "css", "png", "jpg", "jpeg", "gif", "webp", "pdf", "log"];
    let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    KINDS.contains(&kind.as_str())
}

/// The text editor that every system has.
fn plain_editor() -> String {
    if cfg!(windows) {
        let system = std::env::var("SYSTEMROOT").unwrap_or_else(|_| "C:\\Windows".into());
        return format!("{system}\\System32\\notepad.exe");
    }
    "/System/Applications/TextEdit.app".into()
}

/// Opens a file or a folder in the chosen editor.
async fn edit(ctx: &ExtensionContext, places: &Places, path: &Path) -> CoreResult {
    let text = path.to_str().ok_or("The path has characters that cannot be passed on")?;
    let folder = path.is_dir();
    if !folder && !path.is_file() {
        return Err(format!("{} no longer exists", shared::line(&files::name(path))));
    }
    if places.code {
        if let Some(app) = shared::vs_code(ctx).await {
            return shared::open_with(ctx, &app, text).await;
        }
    }
    if folder || harmless(path) {
        let opened = shared::effect(ctx, "host.shell.open", json!({"target": text})).await;
        if folder || opened.is_ok() {
            return opened;
        }
    } else {
        read_text(path)?;
    }
    shared::open_with(ctx, &plain_editor(), text).await
}

/// The text of a file, or why it cannot be shown.
fn read_text(path: &Path) -> Result<String, String> {
    let mut bytes = vec![];
    let file = File::open(path).and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes));
    file.map_err(|error| format!("The file could not be read: {}", files::reason(&error)))?;
    if bytes.len() as u64 > LIMIT {
        return Err("The file is too large".into());
    }
    if bytes.contains(&0) {
        return Err("The file is not text".into());
    }
    String::from_utf8(bytes).map_err(|_| "The file is not UTF-8 text".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_never_opened_directly() {
        for (name, expected) in [("SKILL.MD", true), ("a.toml", true), ("run.sh", false), ("run.bat", false), ("a.command", false), ("Makefile", false), ("x.html", false)] {
            assert_eq!(harmless(Path::new(name)), expected, "{name}");
        }
    }

    #[test]
    fn only_text_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let read = |bytes: &[u8]| {
            std::fs::write(folder.path().join("f"), bytes).unwrap();
            read_text(&folder.path().join("f"))
        };
        assert_eq!(read("Привет".as_bytes()).as_deref(), Ok("Привет"));
        assert!(read(&[65, 0, 66]).is_err() && read(&[0xff, 65]).is_err() && read(&vec![b'a'; 200_001]).is_err());
        assert!(read(&vec![b'a'; 200_000]).is_ok() && read_text(&folder.path().join("none")).is_err());
    }
}
