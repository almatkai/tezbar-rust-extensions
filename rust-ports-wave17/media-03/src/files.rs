//! Folders, file names, programs and the selection in Explorer or Finder.
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tempfile::TempPath;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;
use tokio::process::Command;

/// Test builds use the home folder the test names.
fn home() -> PathBuf {
    #[cfg(feature = "fixture-network")]
    return std::env::var_os("TEZBAR_W17_HOME").map(PathBuf::from).unwrap_or_else(|| "/nonexistent/no-test-home".into());
    #[cfg(not(feature = "fixture-network"))]
    dirs::home_dir().unwrap_or_default()
}

fn known(folder: Option<PathBuf>, usual: &str) -> PathBuf {
    if cfg!(feature = "fixture-network") { home().join(usual) } else { folder.unwrap_or_else(|| home().join(usual)) }
}

/// The folder a preference names. The Music and Downloads folders may have been moved.
pub fn folder(preference: &str) -> PathBuf {
    let raw = preference.trim().trim_matches('"');
    match raw {
        "~/Music" => return known(dirs::audio_dir(), "Music"),
        "~/Downloads" => return known(dirs::download_dir(), "Downloads"),
        _ => {}
    }
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home(), |path, part| path.join(part)),
        _ => PathBuf::from(raw),
    }
}

pub fn is_home(path: &Path) -> bool {
    path == home()
}

/// Files selected in File Explorer or Finder. Having no selection is not an error.
pub async fn selected(ctx: &ExtensionContext, folders: bool) -> Vec<PathBuf> {
    let reply = ctx.host("host.selection.read", json!({"kind": "files", "includeDirectories": folders})).await.unwrap_or_default();
    let paths = match reply {
        Value::String(one) => vec![one],
        Value::Array(many) => many.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => vec![],
    };
    paths.iter().map(PathBuf::from).filter(|path| path.is_absolute()).collect()
}

/// A child process that never flashes a console and ends with its handle.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.kill_on_drop(true).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// Looks for a program on the PATH and in the folders where package managers put it.
pub fn program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let below = |variable: &str, rest: &str| std::env::var_os(variable).map(|root| Path::new(&root).join(rest));
    let usual = if cfg!(feature = "fixture-network") {
        vec![]
    } else if cfg!(windows) {
        vec![
            below("LOCALAPPDATA", "Microsoft/WinGet/Links"),
            below("USERPROFILE", "scoop/shims"),
            below("USERPROFILE", ".cargo/bin"),
            below("PROGRAMDATA", "chocolatey/bin"),
        ]
    } else {
        let mut folders = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"].map(|p| Some(p.into())).to_vec();
        folders.extend([below("HOME", ".local/bin"), below("HOME", ".cargo/bin"), below("HOME", ".nix-profile/bin")]);
        folders
    };
    std::env::split_paths(&path)
        .chain(usual.into_iter().flatten())
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| endings.iter().map(move |end| folder.join(format!("{name}{end}"))))
        .find(|candidate| candidate.is_file())
}

pub fn name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Text from outside as one plain file name without an extension.
pub fn safe_stem(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(80).collect();
    if cleaned.is_empty() { "threads".into() } else { cleaned }
}

/// A new temporary file in `folder`, readable like any other file the user saves.
pub fn fresh(folder: &Path, ending: &str) -> std::io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tezbar-").suffix(ending);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The mask of the user still applies.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(folder)
}

/// `what` with the reason the system gave.
pub fn failed(what: &str, error: &std::io::Error) -> String {
    format!("{what}: {}", ui::clean_line(&error.to_string(), 200))
}

/// Moves a finished temporary file into `folder` under the first free name; never replaces a file.
pub fn place(mut temp: TempPath, folder: &Path, stem: &str, extension: &str) -> Result<PathBuf, String> {
    for attempt in 0..1000 {
        let suffix = if attempt == 0 { String::new() } else { format!(" ({attempt})") };
        let target = folder.join(format!("{stem}{suffix}.{extension}"));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(failed("Could not save the file", &error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_outside_are_plain() {
        assert_eq!(safe_stem("../..\\C:evil"), "Cevil");
        assert_eq!(safe_stem("Привет"), "threads");
        assert_eq!(name(Path::new("/a/Музыка 🎵")), "Музыка 🎵");
    }

    #[test]
    fn placing_never_replaces_a_file() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.png"), "old").unwrap();
        let temp = tempfile::NamedTempFile::new_in(folder.path()).unwrap();
        std::fs::write(temp.path(), "new").unwrap();
        let placed = place(temp.into_temp_path(), folder.path(), "a", "png").unwrap();
        assert_eq!(name(&placed), "a (1).png");
        assert_eq!(std::fs::read(folder.path().join("a.png")).unwrap(), b"old");
    }

    #[test]
    fn a_folder_may_start_at_home() {
        assert_eq!(folder("~"), home());
        assert_eq!(folder("~/a/б"), home().join("a").join("б"));
        assert_eq!(folder(" \"/x/y\" "), PathBuf::from("/x/y"));
        assert_eq!(folder("~x"), PathBuf::from("~x"));
        assert!(is_home(&folder("~")) && !is_home(&folder("~/Music")));
    }
}
