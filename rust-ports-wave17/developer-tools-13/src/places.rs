//! Where the programs of this lane are, and the environment that they expect. After the accepted
//! `developer-tools-11` lane.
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

fn home() -> PathBuf {
    crate::files::home()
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

/// The newest version of Node.js that nvm keeps.
fn nvm() -> Option<PathBuf> {
    let number = |path: &Path| -> Vec<u32> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        name.trim_start_matches('v').split('.').filter_map(|part| part.parse().ok()).collect()
    };
    let versions = std::fs::read_dir(home().join(".nvm/versions/node")).ok()?;
    versions.flatten().map(|entry| entry.path()).max_by_key(|path| number(path)).map(|path| path.join("bin"))
}

/// The folders of the PATH, then those where Node.js tools usually are: an app that was not started
/// from a terminal has a short PATH.
fn folders() -> Vec<PathBuf> {
    let mut all = std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect::<Vec<_>>()).unwrap_or_default();
    if !TEST_BUILD {
        let home = home();
        if cfg!(windows) {
            let data = home.join("AppData");
            all.extend([on_system_drive("Program Files").join("nodejs"), on_system_drive("ProgramData").join("chocolatey").join("bin"), home.join("scoop").join("shims")]);
            all.extend([data.join("Roaming").join("npm"), data.join("Local").join("pnpm"), data.join("Local").join("Volta").join("bin")]);
        } else {
            all.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
            all.extend([".volta/bin", ".local/bin", "Library/pnpm"].map(|folder| home.join(folder)));
            all.extend(nvm());
        }
        all.push(home.join(".bun").join("bin"));
    }
    let mut seen = std::collections::HashSet::new();
    // A relative folder would mean a program next to whatever the command works on.
    all.retain(|folder| folder.is_absolute() && seen.insert(folder.clone()));
    all
}

/// The file itself, or on Windows the program that belongs to it: npm writes "sass" for other
/// shells and "sass.cmd" beside it.
pub fn runnable(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if !cfg!(windows) || matches!(ending.as_str(), "exe" | "cmd" | "bat") {
        return path.is_file().then(|| path.to_owned());
    }
    ["exe", "cmd", "bat"].iter().map(|ending| {
        let mut name = path.as_os_str().to_owned();
        name.push(".");
        name.push(ending);
        PathBuf::from(name)
    }).find(|path| path.is_file())
}

/// Where the program `name` is. Never looks in the current folder.
pub fn find(name: &str) -> Option<PathBuf> {
    folders().iter().find_map(|folder| runnable(&folder.join(name)))
}

/// The usual variables that our own environment lacks. The folder of `program` comes first in the
/// PATH.
pub fn environment(program: &Path) -> Vec<(&'static str, OsString)> {
    let first = program.parent().filter(|folder| folder.is_absolute()).map(Path::to_path_buf);
    let mut found: Vec<(&'static str, OsString)> = vec![];
    if let Ok(path) = std::env::join_paths(first.into_iter().chain(folders())) {
        found.push(("PATH", path));
    }
    if cfg!(windows) {
        let drive = on_system_drive("").to_string_lossy().trim_end_matches('\\').to_owned();
        let data = home().join("AppData");
        for (name, value) in [
            ("LOCALAPPDATA", data.join("Local").into_os_string()),
            ("APPDATA", data.join("Roaming").into_os_string()),
            ("ProgramFiles", on_system_drive("Program Files").into_os_string()),
            ("ProgramFiles(x86)", on_system_drive("Program Files (x86)").into_os_string()),
            ("ProgramData", on_system_drive("ProgramData").into_os_string()),
            ("SystemDrive", drive.into()),
            ("ComSpec", system_root().join("System32").join("cmd.exe").into_os_string()),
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
    fn programs_are_found_by_their_path() {
        let folder = tempfile::tempdir().unwrap();
        let typed = folder.path().join("tool");
        let there = if cfg!(windows) { folder.path().join("tool.cmd") } else { typed.clone() };
        assert_eq!(runnable(&typed), None);
        std::fs::write(&there, "").unwrap();
        assert_eq!(runnable(&typed), Some(there.clone()));
        assert_eq!(runnable(&there), Some(there));
        assert_eq!(runnable(Path::new("tool")), None);
        assert_eq!(find("no-such-tool-anywhere"), None);
    }
}
