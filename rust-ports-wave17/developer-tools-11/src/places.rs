//! Where the programs of this lane are, and the environment that they expect.
//!
//! Tezbar starts an extension with a short environment: PATH, HOME, USERPROFILE, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A build for the protocol tests finds programs only on the PATH that the test made, so it can
/// never start the real one.
const TEST_BUILD: bool = cfg!(feature = "fixture-network");

fn variable(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_default()
}

pub fn local_data() -> PathBuf {
    variable("LOCALAPPDATA").map_or_else(|| home().join("AppData").join("Local"), PathBuf::from)
}

fn system_root() -> PathBuf {
    variable("SYSTEMROOT").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

/// The root of the system drive with its slash, or a folder there.
fn on_system_drive(folder: &str) -> PathBuf {
    let mut path = system_root().components().take(1).collect::<PathBuf>().into_os_string();
    path.push(std::path::MAIN_SEPARATOR_STR);
    path.push(folder);
    path.into()
}

pub fn program_files() -> PathBuf {
    on_system_drive("Program Files")
}

/// `~/x` in the home folder.
pub fn expand(raw: &str) -> PathBuf {
    match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        Some(rest) => home().join(rest),
        None => raw.into(),
    }
}

/// A path as it is shown: with `~` for the home folder.
pub fn short(raw: &str) -> String {
    let home = home();
    match Path::new(raw).strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) if !home.as_os_str().is_empty() => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        _ => raw.into(),
    }
}

fn path_folders() -> Vec<PathBuf> {
    let folders = std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect::<Vec<_>>()).unwrap_or_default();
    folders.into_iter().filter(|folder| folder.is_absolute()).collect()
}

/// The first of the usual places of a program that exists. Never looks in the current folder.
pub fn find(name: &str, usual: &[PathBuf]) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let candidates = if TEST_BUILD { path_folders().into_iter().map(|folder| folder.join(&file)).collect() } else { usual.to_vec() };
    candidates.into_iter().find(|path| path.is_absolute() && path.is_file())
}

/// The usual variables that our own environment lacks. The folder of `program` comes first in the
/// PATH.
pub fn environment(program: &Path) -> Vec<(&'static str, OsString)> {
    let mut folders: Vec<PathBuf> = program.parent().filter(|folder| folder.is_absolute()).map(Path::to_path_buf).into_iter().chain(path_folders()).collect();
    if !cfg!(windows) && !TEST_BUILD {
        // An app started from the Dock knows only the folders of the system.
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    }
    let mut found: Vec<(&'static str, OsString)> = vec![];
    if let Ok(path) = std::env::join_paths(folders) {
        found.push(("PATH", path));
    }
    if cfg!(windows) {
        let drive = on_system_drive("").to_string_lossy().trim_end_matches('\\').to_owned();
        for (name, value) in [
            ("LOCALAPPDATA", local_data().into_os_string()),
            ("APPDATA", home().join("AppData").join("Roaming").into_os_string()),
            ("ProgramFiles", program_files().into_os_string()),
            ("ProgramData", on_system_drive("ProgramData").into_os_string()),
            ("SystemDrive", drive.into()),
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
    fn programs_have_fixed_places() {
        let folder = tempfile::tempdir().unwrap();
        let there = folder.path().join("tool");
        assert_eq!(find("tool", std::slice::from_ref(&there)), None);
        std::fs::write(&there, "").unwrap();
        assert_eq!(find("tool", &["tool".into(), there.clone()]), Some(there));
    }

    #[test]
    fn home_is_shortened_and_expanded() {
        let inside = home().join("code").join("app");
        let shown = short(&inside.to_string_lossy());
        assert!(shown.starts_with('~') && shown.ends_with("app"), "{shown}");
        assert_eq!(expand(&shown), inside);
        assert_eq!((short("/srv/app"), short(&home().to_string_lossy())), ("/srv/app".into(), "~".into()));
    }
}
