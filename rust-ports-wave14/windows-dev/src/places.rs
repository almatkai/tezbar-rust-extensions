//! Where programs and folders are, and the environment that programs expect.
//!
//! Tezbar starts an extension with a short environment: PATH, HOME, USERPROFILE, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A build for the protocol tests only finds programs on the PATH that the test made, so it can
/// never start the real adb, Scoop or WSL.
const TEST_BUILD: bool = cfg!(feature = "fixture-network");

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).or_else(dirs::home_dir).unwrap_or_default()
}

pub fn local_data() -> PathBuf {
    variable("LOCALAPPDATA").unwrap_or_else(|| home().join("AppData").join("Local"))
}

pub fn system_root() -> PathBuf {
    variable("SYSTEMROOT").unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// A folder at the root of the system drive, such as `Program Files`.
pub fn on_system_drive(folder: &str) -> PathBuf {
    let mut path = system_root().components().take(1).collect::<PathBuf>().into_os_string();
    path.push(std::path::MAIN_SEPARATOR_STR);
    path.push(folder);
    path.into()
}

/// A path as a person types it: `~` is the home folder, quotes are dropped, and either slash
/// works on Windows.
pub fn expand(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"').trim();
    let rest = raw.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    let path = match rest {
        Some(rest) => home().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(raw),
    };
    path.components().collect()
}

pub fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Also true for Windows' app aliases, which are links that cannot be opened as files.
pub fn present(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whether two paths mean the same place. Windows ignores case.
pub fn key(path: &Path) -> String {
    let path = path.components().collect::<PathBuf>().to_string_lossy().into_owned();
    if cfg!(windows) { path.to_lowercase() } else { path }
}

fn search_path() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> =
        std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    if !TEST_BUILD {
        if cfg!(windows) {
            let system = system_root().join("System32");
            folders.push(home().join("scoop").join("shims"));
            folders.push(local_data().join("Microsoft").join("WindowsApps"));
            folders.push(system.join("WindowsPowerShell").join("v1.0"));
            folders.push(system);
        } else {
            folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
        }
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a program. Never looks in the current folder.
pub fn program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    search_path()
        .into_iter()
        .find_map(|folder| endings.iter().map(|end| folder.join(format!("{name}{end}"))).find(|path| present(path)))
}

/// A program at its usual place below one of the folders for installed applications.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn installed(relative: &str) -> Option<PathBuf> {
    let mut folders = vec![local_data().join("Programs")];
    if !TEST_BUILD {
        folders.extend(["Program Files", "Program Files (x86)"].map(on_system_drive));
    }
    folders.into_iter().map(|folder| folder.join(relative)).find(|path| path.is_file())
}

/// The usual variables that our own environment lacks.
pub fn environment() -> Vec<(&'static str, OsString)> {
    let mut found: Vec<(&'static str, OsString)> = Vec::new();
    if let Ok(path) = std::env::join_paths(search_path()) {
        found.push(("PATH", path));
    }
    if cfg!(windows) {
        let system = system_root().join("System32");
        let mut drive = on_system_drive("").into_os_string();
        if let Some(text) = drive.to_str() {
            drive = text.trim_end_matches('\\').into();
        }
        for (name, value) in [
            ("LOCALAPPDATA", local_data().into_os_string()),
            ("APPDATA", home().join("AppData").join("Roaming").into_os_string()),
            ("ProgramFiles", on_system_drive("Program Files").into_os_string()),
            ("ProgramFiles(x86)", on_system_drive("Program Files (x86)").into_os_string()),
            ("ProgramData", on_system_drive("ProgramData").into_os_string()),
            ("SystemDrive", drive),
            ("ComSpec", system.join("cmd.exe").into_os_string()),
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
    fn typed_paths_are_understood() {
        assert_eq!(expand(" ~/code/ "), home().join("code"));
        assert_eq!(expand("~backup"), PathBuf::from("~backup"));
        assert_eq!(expand("\"~/Проект один\""), home().join("Проект один"));
        assert_eq!(expand(""), PathBuf::new());
    }

    #[test]
    fn a_missing_program_is_none() {
        assert_eq!(program("tezbar-no-such-program"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_variables_are_complete() {
        let found = environment();
        let value = |name: &str| found.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()).or_else(|| std::env::var_os(name));
        assert!(value("SystemDrive").is_some_and(|v| v.len() == 2), "{:?}", value("SystemDrive"));
        assert!(value("ProgramFiles").is_some_and(|v| Path::new(&v).is_absolute()));
        assert_eq!(key(Path::new(r"C:\A/b\")), key(Path::new(r"c:\a\B")));
    }
}
