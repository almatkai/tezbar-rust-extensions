//! Where programs and folders are, and the environment that programs expect.
//!
//! Tezbar starts an extension with a short environment: PATH, HOME, USERPROFILE, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A build for the protocol tests finds programs only on the PATH that the test made, so it can
/// never start the real git.
pub const TEST_BUILD: bool = cfg!(feature = "fixture-network");

fn variable(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_default()
}

fn local_data() -> PathBuf {
    variable("LOCALAPPDATA").map_or_else(|| home().join("AppData").join("Local"), PathBuf::from)
}

pub fn system_root() -> PathBuf {
    variable("SYSTEMROOT").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

/// The root of the system drive with its slash, or a folder there such as `Program Files`.
fn on_system_drive(folder: &str) -> PathBuf {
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

/// A path with `~` for the home folder.
pub fn short(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if home().is_absolute() => Path::new("~").join(rest).display().to_string(),
        _ => path.display().to_string(),
    }
}

fn search_path() -> Vec<PathBuf> {
    let given: Vec<PathBuf> = std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    let mut folders = vec![];
    if TEST_BUILD {
        folders = given;
    } else if cfg!(windows) {
        folders.extend(given);
        folders.extend([on_system_drive("Program Files").join("Git").join("cmd"), local_data().join("Programs").join("Git").join("cmd")]);
        folders.extend([home().join("scoop").join("shims"), local_data().join("Microsoft").join("WinGet").join("Links")]);
        folders.push(system_root().join("System32"));
    } else {
        // An app started from the Dock knows only the folders of the system. Hooks and tools such
        // as Git LFS usually live in the first ones.
        folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        folders.extend(given);
        folders.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a program. Never looks in the current folder.
pub fn program(name: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    search_path().into_iter().map(|folder| folder.join(&name)).find(|path| path.is_file())
}

/// The usual variables that our own environment lacks. The folder of `program` comes first in the
/// PATH.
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
            ("APPDATA", home().join("AppData").join("Roaming").into_os_string()),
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
    fn typed_paths_are_understood() {
        assert_eq!(expand(" ~/notes/ "), home().join("notes"));
        assert_eq!(expand("~backup"), PathBuf::from("~backup"));
        assert_eq!(expand("\"~/Мои заметки/a.md\""), home().join("Мои заметки").join("a.md"));
        assert_eq!(expand(""), PathBuf::new());
    }

    #[test]
    fn missing_programs_are_none() {
        assert_eq!(program("tezbar-no-such-program"), None);
    }

    #[test]
    fn a_program_finds_its_neighbours() {
        let folder = std::env::temp_dir().join("tools");
        let path = environment(&folder.join("git")).into_iter().find(|(name, _)| *name == "PATH").unwrap().1;
        assert_eq!(std::env::split_paths(&path).next(), Some(folder));
    }
}
