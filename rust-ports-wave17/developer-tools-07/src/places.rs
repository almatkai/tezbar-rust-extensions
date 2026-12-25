//! Where programs and folders are, and the environment that programs expect.
//!
//! Tezbar starts an extension with a short environment: PATH, HOME, USERPROFILE, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A build for the protocol tests finds programs only on the PATH that the test made, so it can
/// never start the real git, Ruby or qmd.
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

/// Numbers in a name such as `v22.17.0`, for finding the newest.
fn version(name: &str) -> Vec<u32> {
    name.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
}

/// Folders inside `parent` whose name starts with `prefix`, the newest version first.
fn versions(parent: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.starts_with(prefix).then(|| (version(&name), entry.path()))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, path)| path).collect()
}

/// Node versions that a version manager keeps, the default one first.
fn node_folders(home: &Path) -> Vec<PathBuf> {
    let nvm = home.join(".nvm");
    let chosen = std::fs::read_to_string(nvm.join("alias").join("default")).unwrap_or_default();
    let chosen = chosen.trim().trim_start_matches('v');
    let prefix = if chosen.starts_with(|c: char| c.is_ascii_digit()) { format!("v{chosen}") } else { "v".to_owned() };
    let fnm = home.join(".local").join("share").join("fnm");
    let mut folders: Vec<PathBuf> = versions(&nvm.join("versions").join("node"), &prefix).into_iter().take(1).map(|path| path.join("bin")).collect();
    folders.push(home.join(".fnm").join("current").join("bin"));
    folders.push(fnm.join("aliases").join("default").join("bin"));
    folders.push(fnm.join("current").join("bin"));
    folders
}

fn search_path() -> Vec<PathBuf> {
    let given: Vec<PathBuf> = std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    let mut folders = vec![];
    if TEST_BUILD {
        folders = given;
    } else {
        let home = home();
        let own = |parts: [&str; 2]| home.join(parts[0]).join(parts[1]);
        let shims = [[".rbenv", "shims"], [".asdf", "shims"], [".volta", "bin"], [".bun", "bin"], [".local", "bin"]].map(own);
        if cfg!(windows) {
            let programs = on_system_drive("Program Files");
            folders.extend(given);
            folders.extend([programs.join("Git").join("cmd"), local_data().join("Programs").join("Git").join("cmd")]);
            folders.extend(versions(&on_system_drive(""), "Ruby").into_iter().map(|path| path.join("bin")));
            folders.extend([roaming_data().join("npm"), programs.join("nodejs"), home.join("scoop").join("shims")]);
            folders.push(local_data().join("Microsoft").join("WinGet").join("Links"));
            folders.extend(shims);
            folders.push(system_root().join("System32"));
        } else {
            // An app started from the Dock knows only the folders of the system, whose old Ruby
            // should not win over the one the user installed.
            folders.extend(node_folders(&home));
            folders.extend(shims);
            folders.push(home.join(".local/share/mise/shims"));
            folders.push(home.join(".rvm/rubies/default/bin"));
            folders.extend(["/opt/homebrew/opt/ruby/bin", "/usr/local/opt/ruby/bin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
            folders.extend(given);
            folders.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
        }
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// What a program file can be called.
fn names(name: &str) -> Vec<String> {
    const ENDINGS: [&str; 3] = [".exe", ".cmd", ".bat"];
    let lower = name.to_lowercase();
    // On Windows a file without an ending is a script for another system.
    if !cfg!(windows) || ENDINGS.iter().any(|end| lower.ends_with(end)) { vec![name.to_owned()] } else { ENDINGS.map(|end| format!("{name}{end}")).into() }
}

/// The full path of a program. Never looks in the current folder.
pub fn program(name: &str) -> Option<PathBuf> {
    let names = names(name);
    search_path().into_iter().find_map(|folder| names.iter().map(|name| folder.join(name)).find(|path| path.is_file()))
}

/// A program at a path the user typed; on Windows the ending may be missing.
pub fn program_at(raw: &str) -> Option<PathBuf> {
    let path = expand(raw);
    let (folder, name) = (path.parent()?, path.file_name()?.to_str()?);
    names(name).into_iter().map(|name| folder.join(name)).find(|path| path.is_absolute() && path.is_file())
}

/// The usual variables that our own environment lacks. The folder of `program` comes first in the
/// PATH, because scripts look for their runtime there.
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
    fn typed_paths_are_understood() {
        assert_eq!(expand(" ~/notes/ "), home().join("notes"));
        assert_eq!(expand("~backup"), PathBuf::from("~backup"));
        assert_eq!(expand("\"~/Мои заметки/a.md\""), home().join("Мои заметки").join("a.md"));
        assert_eq!(expand(""), PathBuf::new());
    }

    #[test]
    fn missing_programs_are_none() {
        assert_eq!(program("tezbar-no-such-program"), None);
        assert_eq!([program_at(""), program_at("relative/ruby"), program_at("~/tezbar-no-such-program")], [None, None, None]);
    }

    #[test]
    fn the_newest_version_comes_first() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["v9.1.0", "v22.17.0", "v22.3.1", "other"] {
            std::fs::create_dir(temp.path().join(name)).unwrap();
        }
        let found = |prefix: &str| versions(temp.path(), prefix).iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(found("v"), ["v22.17.0", "v22.3.1", "v9.1.0"]);
        assert_eq!(found("v22.3"), ["v22.3.1"]);
        assert!(versions(&temp.path().join("missing"), "v").is_empty());
    }

    #[test]
    fn a_program_finds_its_neighbours() {
        let folder = std::env::temp_dir().join("tools");
        let path = environment(&folder.join("qmd")).into_iter().find(|(name, _)| *name == "PATH").unwrap().1;
        assert_eq!(std::env::split_paths(&path).next(), Some(folder));
    }

    #[cfg(windows)]
    #[test]
    fn windows_programs_need_an_ending() {
        assert_eq!(names("qmd"), ["qmd.exe", "qmd.cmd", "qmd.bat"]);
        assert_eq!(names("Git.EXE"), ["Git.EXE"]);
        let shell = on_system_drive("").join(system_root().strip_prefix(on_system_drive("")).unwrap()).join("System32").join("cmd");
        assert!(program_at(&shell.to_string_lossy()).is_some_and(|path| path.ends_with("cmd.exe")));
    }
}
