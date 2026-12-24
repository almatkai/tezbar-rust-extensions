//! Helpers that several file tools need: host calls, programs, paths and file names.
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
};
use tempfile::TempPath;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;
use tokio::process::Command;

/// Finishes a view, but keeps the ids of the view before it: a progress update that
/// arrives while the user clicks must not swallow the click.
pub fn finish(view: ui::View, state: &mut Value, title: &str, root: Value) -> Value {
    let previous = state["actions"].take();
    let mut reply = view.finish(state, title, root);
    state["previous"] = previous;
    reply["refreshMs"] = Value::Null;
    reply
}

pub fn route(state: &Value, payload: &Value) -> Option<(String, Value)> {
    ui::route(state, payload).or_else(|| {
        let old = state["previous"].get(payload["actionId"].as_str()?)?;
        Some((old["verb"].as_str()?.to_owned(), old["data"].clone()))
    })
}

pub async fn confirm(ctx: &ExtensionContext, title: &str, message: &str, button: &str) -> Result<bool, String> {
    let reply = ctx
        .host(
            "host.dialog.confirm",
            json!({"title": title, "message": message, "buttons": ["Cancel", button], "type": "warning"}),
        )
        .await?;
    Ok(reply["response"] == 1)
}

pub async fn settings(ctx: &ExtensionContext) -> CoreResult {
    ctx.host("host.settings.open", json!({"section": "extensions"})).await?;
    Ok(sdk::unchanged())
}

pub async fn reveal(ctx: &ExtensionContext, path: &str) -> CoreResult {
    let reply = ctx.host("host.shell.reveal", json!({"path": path})).await?;
    ui::checked(reply, "Tezbar could not show that file")?;
    Ok(sdk::unchanged())
}

pub async fn open_path(ctx: &ExtensionContext, path: &str) -> CoreResult {
    if !Path::new(path).exists() {
        return Err("That file or folder no longer exists".into());
    }
    ui::checked(sdk::open(ctx, path).await?, "Tezbar could not open that file")?;
    Ok(sdk::unchanged())
}

/// Files selected in File Explorer or Finder. Having no selection is not an error.
pub async fn selected_paths(ctx: &ExtensionContext, folders: bool) -> Vec<String> {
    let reply = ctx
        .host("host.selection.read", json!({"kind": "files", "includeDirectories": folders}))
        .await
        .unwrap_or_default();
    strings(&reply)
}

pub fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(one) if !one.is_empty() => vec![one.clone()],
        Value::Array(many) => many.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => vec![],
    }
}

/// A child process that never flashes a console and dies with its handle.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.kill_on_drop(true).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// Looks for a program: an explicit override first, then PATH, then the usual install folders.
pub fn find_program(name: &str, override_variable: Option<&str>, extra: &[PathBuf]) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let chosen = override_variable.and_then(std::env::var_os).map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folder = |variable: &str, rest: &str| std::env::var_os(variable).map(|root| Path::new(&root).join(rest));
    let usual = if cfg!(windows) {
        vec![
            folder("LOCALAPPDATA", "Microsoft/WinGet/Links"),
            folder("LOCALAPPDATA", "Microsoft/WindowsApps"),
            folder("PROGRAMDATA", "chocolatey/bin"),
            folder("USERPROFILE", "scoop/shims"),
        ]
    } else {
        ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(|p| Some(p.into())).to_vec()
    };
    chosen
        .into_iter()
        .chain(extra.iter().map(|dir| dir.join(&file)))
        .chain(std::env::split_paths(&path).map(|dir| dir.join(&file)))
        .chain(usual.into_iter().flatten().map(|dir| dir.join(&file)))
        .find(|candidate| candidate.is_absolute() && candidate.is_file())
}

pub fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().unwrap_or_default();
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
}

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1000.0 {
            return if unit == "B" { format!("{bytes} B") } else { format!("{value:.1} {unit}") };
        }
        value /= 1000.0;
    }
    format!("{value:.1} TB")
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// Turns any text, including a hostile name from the network, into one plain file name.
pub fn safe_file_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).find(|part| !part.trim().is_empty()).unwrap_or_default();
    let cleaned: String = last
        .chars()
        // Bidirectional and zero-width marks can disguise an extension.
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    let (stem, extension) = split_name(cleaned);
    let extension = ui::bounded(extension, 30);
    let mut stem = ui::bounded(stem, 150);
    let device = stem.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |prefix: &str| {
        device.strip_prefix(prefix).is_some_and(|n| matches!(n.chars().collect::<Vec<_>>()[..], ['0'..='9' | '¹' | '²' | '³']))
    };
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT") {
        stem.insert(0, '_');
    }
    if stem.is_empty() || stem.chars().all(|c| c == '.') {
        stem = "file".into();
    }
    if extension.is_empty() { stem } else { format!("{stem}.{extension}") }
}

/// `("archive.tar", "gz")`; a leading dot belongs to the name.
pub fn split_name(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, extension),
        _ => (name, ""),
    }
}

/// Moves a finished temporary file into `dir` under the first free name. Existing files are
/// never replaced, even if one appears between the check and the move.
pub fn place(mut temp: TempPath, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let (stem, extension) = split_name(name);
    for attempt in 0..1000 {
        let target = dir.join(numbered(stem, extension, attempt));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(format!("Could not save the file: {}", error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

pub fn numbered(stem: &str, extension: &str, attempt: usize) -> String {
    let suffix = if attempt == 0 { String::new() } else { format!("_{attempt}") };
    let dot = if extension.is_empty() { "" } else { "." };
    format!("{stem}{suffix}{dot}{extension}")
}

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_become_plain_file_names() {
        for (raw, expected) in [
            ("../../Windows/evil.exe", "evil.exe"),
            ("C:\\Users\\x\\a.txt", "a.txt"),
            ("..", "file"),
            ("", "file"),
            ("a/b/", "b"),
            ("con", "_con"),
            ("Con.txt", "_Con.txt"),
            ("COM1.log", "_COM1.log"),
            ("command.txt", "command.txt"),
            ("stream.txt:hidden", "stream.txt_hidden"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"),
            ("name. . ", "name"),
            ("отчёт 📄.pdf", "отчёт 📄.pdf"),
            (".gitignore", ".gitignore"),
        ] {
            assert_eq!(safe_file_name(raw), expected, "{raw:?}");
        }
        let long = safe_file_name(&format!("{}.jpeg", "ж".repeat(5000)));
        assert!(long.len() < 200 && long.ends_with(".jpeg"), "{long}");
    }

    #[test]
    fn placing_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old").unwrap();
        let temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(temp.path(), "new").unwrap();
        let placed = place(temp.into_temp_path(), dir.path(), "a.txt").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a_1.txt");
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(placed).unwrap(), "new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_click_on_the_previous_view_still_counts() {
        let mut state = json!({});
        let mut first = ui::View::default();
        let id = first.action("Cancel", "cancel", Value::Null);
        finish(first, &mut state, "T", ui::node("List", json!({}), vec![]));
        finish(ui::View::default(), &mut state, "T", ui::node("List", json!({}), vec![]));
        assert_eq!(route(&state, &json!({"actionId": id})).unwrap().0, "cancel");
        finish(ui::View::default(), &mut state, "T", ui::node("List", json!({}), vec![]));
        assert_eq!(route(&state, &json!({"actionId": id})), None);
    }

    #[test]
    fn sizes_and_home_folders_read_naturally() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_500_000), "1.5 MB");
        assert_eq!(size(u64::MAX), "18446744.1 TB");
        assert_eq!(expand_home("~/Downloads"), dirs::home_dir().unwrap().join("Downloads"));
        assert_eq!(expand_home("~name"), PathBuf::from("~name"));
    }
}
