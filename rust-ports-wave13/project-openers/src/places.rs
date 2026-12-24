//! Well-known folders and the way paths are written for people.
//!
//! Tezbar starts extensions with a short environment: PATH, USERPROFILE, HOME, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .or_else(dirs::home_dir)
        .unwrap_or_default()
}

/// `%LOCALAPPDATA%`, or `~/Library/Application Support` on macOS.
pub fn local_data() -> PathBuf {
    if cfg!(windows) {
        variable("LOCALAPPDATA")
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(|| home().join("AppData").join("Local"))
    } else {
        home().join("Library/Application Support")
    }
}

#[cfg(windows)]
pub fn system_root() -> PathBuf {
    variable("SYSTEMROOT").unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// A path as typed in a setting: `~` is the home folder and either slash works on Windows.
pub fn expand(raw: &str) -> PathBuf {
    let raw = raw.trim();
    let rest = raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    let path = match rest {
        Some(rest) => home().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(raw),
    };
    // Rebuilding from the parts makes the separators uniform and drops a trailing one.
    path.components().collect()
}

/// The path with the home folder shortened to `~`.
pub fn display(path: &str) -> String {
    let home = home();
    match Path::new(path).strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => {
            if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display())
            }
        }
        _ => path.to_owned(),
    }
}

pub fn name(path: &Path) -> String {
    path.file_name().and_then(|n| n.to_str()).map_or_else(|| path.display().to_string(), str::to_owned)
}

pub fn parent(path: &str) -> String {
    Path::new(path).parent().and_then(Path::to_str).unwrap_or(path).to_owned()
}

/// How a path is compared: Windows ignores case.
pub fn key(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

/// Whether something is there. Unlike `Path::exists` it also sees Windows' app aliases, which
/// are links that cannot be opened as files.
pub fn present(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

pub fn is_absolute_clean(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)
}

fn search_path() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    folders.push(home().join(".cargo").join("bin"));
    if cfg!(windows) {
        folders.push(local_data().join("Microsoft").join("WindowsApps"));
    } else {
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a command-line program. Never looks in the current folder.
pub fn program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let dotted = cfg!(windows) && Path::new(name).extension().is_some();
    search_path().into_iter().find_map(|folder| {
        if dotted {
            return Some(folder.join(name)).filter(|path| present(path));
        }
        endings.iter().map(|end| folder.join(format!("{name}{end}"))).find(|path| present(path))
    })
}

/// The usual variables that programs expect and that our own environment lacks.
pub fn environment() -> Vec<(&'static str, OsString)> {
    let mut found: Vec<(&'static str, OsString)> = Vec::new();
    if let Ok(path) = std::env::join_paths(search_path()) {
        found.push(("PATH", path));
    }
    #[cfg(windows)]
    {
        let root = system_root();
        let drive: PathBuf = root.components().take(1).collect();
        let on_drive = |folder: &str| {
            let mut path = drive.as_os_str().to_owned();
            path.push(folder);
            path
        };
        let roaming = dirs::data_dir().unwrap_or_else(|| home().join("AppData").join("Roaming"));
        for (name, value) in [
            ("LOCALAPPDATA", local_data().into_os_string()),
            ("APPDATA", roaming.into_os_string()),
            ("ProgramFiles", on_drive(r"\Program Files")),
            ("ProgramFiles(x86)", on_drive(r"\Program Files (x86)")),
            ("ProgramData", on_drive(r"\ProgramData")),
            ("SystemDrive", drive.clone().into_os_string()),
            ("ComSpec", root.join("System32").join("cmd.exe").into_os_string()),
            ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
        ] {
            if std::env::var_os(name).is_none() {
                found.push((name, value));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_shortened_only_as_a_whole_folder() {
        let inside = home().join("Проекты").join("a b");
        let shown = display(inside.to_str().unwrap());
        assert_eq!(shown, format!("~{0}Проекты{0}a b", std::path::MAIN_SEPARATOR));
        assert_eq!(expand(&shown), inside);
        assert_eq!(display(home().to_str().unwrap()), "~");
        let sibling = format!("{}-old", home().display());
        assert_eq!(display(&sibling), sibling);
    }

    #[test]
    fn a_tilde_inside_a_name_stays() {
        assert_eq!(expand("~backup"), PathBuf::from("~backup"));
        assert_eq!(expand(" ~/code/ "), home().join("code"));
    }

    #[test]
    fn a_missing_program_is_none() {
        assert_eq!(program("tezbar-no-such-program"), None);
    }
}