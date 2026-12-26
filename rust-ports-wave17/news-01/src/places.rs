//! Where the Salesforce CLI is, and the environment that it expects.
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

fn local_data() -> PathBuf {
    variable("LOCALAPPDATA").map_or_else(|| home().join("AppData").join("Local"), PathBuf::from)
}

fn roaming_data() -> PathBuf {
    variable("APPDATA").map_or_else(|| home().join("AppData").join("Roaming"), PathBuf::from)
}

fn system_root() -> PathBuf {
    variable("SYSTEMROOT").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

/// The root of the system drive with its slash, or a folder there such as `Program Files`.
fn on_system_drive(folder: &str) -> PathBuf {
    let mut path = system_root().components().take(1).collect::<PathBuf>().into_os_string();
    path.push(std::path::MAIN_SEPARATOR_STR);
    path.push(folder);
    path.into()
}

/// The folders of the Node versions that nvm installed, the newest name first.
fn node_versions() -> Vec<PathBuf> {
    let Ok(found) = std::fs::read_dir(home().join(".nvm").join("versions").join("node")) else { return vec![] };
    let mut folders: Vec<PathBuf> = found.flatten().take(100).map(|entry| entry.path().join("bin")).collect();
    folders.sort_unstable();
    folders.reverse();
    folders
}

fn search_path() -> Vec<PathBuf> {
    let given: Vec<PathBuf> = std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    let mut folders = vec![];
    if TEST_BUILD {
        folders = given;
    } else if cfg!(windows) {
        folders.extend(given);
        let programs = on_system_drive("Program Files");
        folders.extend([programs.join("sf").join("bin"), programs.join("nodejs"), roaming_data().join("npm")]);
        folders.extend([home().join("scoop").join("shims"), system_root().join("System32")]);
    } else {
        // An app started from the Dock knows only the folders of the system.
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/local/sf/bin"].map(PathBuf::from));
        folders.extend(given);
        folders.extend([home().join(".volta").join("bin"), home().join(".local").join("bin")]);
        folders.extend(node_versions());
        folders.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a program. Never looks in the current folder. On Windows, programs made with
/// Node are started through a `.cmd` file; the standard library quotes arguments for those safely
/// and refuses what cannot be quoted.
pub fn program(name: &str) -> Option<PathBuf> {
    let names = if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_owned()] };
    search_path().into_iter().flat_map(|folder| names.iter().map(move |name| folder.join(name)).collect::<Vec<_>>()).find(|path| path.is_file())
}

/// The usual variables that our own environment lacks. The folder of `program` comes first in the
/// PATH, because that is where the Node of the program is.
pub fn environment(program: &Path) -> Vec<(&'static str, OsString)> {
    let mut found: Vec<(&'static str, OsString)> = Vec::new();
    let folders = program.parent().filter(|folder| folder.is_absolute()).map(Path::to_path_buf).into_iter().chain(search_path());
    if let Ok(path) = std::env::join_paths(folders) {
        found.push(("PATH", path));
    }
    if cfg!(windows) {
        let system = system_root().join("System32");
        let drive = on_system_drive("").to_string_lossy().trim_end_matches('\\').to_owned();
        for (name, value) in [
            ("LOCALAPPDATA", local_data().into_os_string()),
            ("APPDATA", roaming_data().into_os_string()),
            ("ProgramFiles", on_system_drive("Program Files").into_os_string()),
            ("ProgramFiles(x86)", on_system_drive("Program Files (x86)").into_os_string()),
            ("ProgramData", on_system_drive("ProgramData").into_os_string()),
            ("SystemDrive", drive.into()),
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
    fn missing_programs_are_none() {
        assert_eq!(program("tezbar-no-such-program"), None);
    }

    #[test]
    fn a_program_finds_its_neighbours() {
        let folder = std::env::temp_dir().join("tools");
        let path = environment(&folder.join("sf")).into_iter().find(|(name, _)| *name == "PATH").unwrap().1;
        assert_eq!(std::env::split_paths(&path).next(), Some(folder));
    }
}
