//! Where programs and folders are.
//!
//! Tezbar starts an extension with a short environment: PATH, HOME, USERPROFILE, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
//!
//! A build for the protocol tests never looks at the real computer: the system drive is the
//! folder `machine` in the test's own home folder, and programs come from there or from the PATH
//! that the test made.
use std::path::{Path, PathBuf};

const TEST_BUILD: bool = cfg!(feature = "fixture-network");

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).or_else(dirs::home_dir).unwrap_or_default()
}

/// A folder at the root of the system drive, such as `Program Files`.
pub fn machine(folder: &str) -> PathBuf {
    if TEST_BUILD {
        return home().join("machine").join(folder);
    }
    if cfg!(windows) {
        let windows = variable("SYSTEMROOT").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let mut root = windows.components().take(1).collect::<PathBuf>().into_os_string();
        root.push(std::path::MAIN_SEPARATOR_STR);
        return PathBuf::from(root).join(folder);
    }
    Path::new("/").join(folder)
}

pub fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Also true for Windows' app aliases, which are links that cannot be opened as files.
pub fn present(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|about| !about.is_dir())
}

fn search_path() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> =
        std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    #[cfg(windows)]
    folders.push(windows::local_data().join("Microsoft").join("WindowsApps"));
    if !cfg!(windows) && !TEST_BUILD {
        folders.push("/usr/bin".into());
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a program on the PATH. Never looks in the current folder.
pub fn program(file: &str) -> Option<PathBuf> {
    search_path().into_iter().map(|folder| folder.join(file)).find(|path| present(path))
}

#[cfg(windows)]
pub use windows::*;

#[cfg(windows)]
mod windows {
    use super::*;

    pub fn local_data() -> PathBuf {
        home().join("AppData").join("Local")
    }

    pub fn roaming_data() -> PathBuf {
        home().join("AppData").join("Roaming")
    }

    pub fn system_root() -> PathBuf {
        if TEST_BUILD {
            return machine("Windows");
        }
        variable("SYSTEMROOT").unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
    }

    /// A program that comes with Windows.
    pub fn system_program(relative: &str) -> PathBuf {
        system_root().join("System32").join(relative)
    }

    pub fn program_files() -> [PathBuf; 2] {
        ["Program Files", "Program Files (x86)"].map(machine)
    }

    /// The value of a usual variable, also when our own environment lacks it.
    fn usual(name: &str) -> Option<PathBuf> {
        let drive = || {
            let root = machine("").to_string_lossy().trim_end_matches('\\').to_owned();
            PathBuf::from(root)
        };
        Some(match name.to_ascii_lowercase().as_str() {
            "userprofile" => home(),
            "localappdata" => local_data(),
            "appdata" => roaming_data(),
            "programfiles" | "programw6432" => machine("Program Files"),
            "programfiles(x86)" => machine("Program Files (x86)"),
            "programdata" | "allusersprofile" => machine("ProgramData"),
            "systemdrive" => drive(),
            "systemroot" | "windir" => system_root(),
            _ => return variable(name),
        })
    }

    /// Replaces `%NAME%` the way Windows does for texts in the registry.
    pub fn expand(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('%') {
            out.push_str(before);
            let known = after.split_once('%').and_then(|(name, tail)| Some((usual(name)?, tail)));
            match known {
                Some((value, tail)) => {
                    out.push_str(&value.to_string_lossy());
                    rest = tail;
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn variables_are_replaced() {
            let files = machine("Program Files");
            assert_eq!(expand(r"%ProgramFiles%\PuTTY"), files.join("PuTTY").to_string_lossy());
            assert_eq!(expand(r"%AppData%\ж%"), format!(r"{}\ж%", roaming_data().display()));
            assert_eq!(expand("100% sure"), "100% sure");
            assert_eq!(expand("%tezbar-none%x"), "%tezbar-none%x");
            assert_eq!(expand("%SystemDrive%").len(), 2);
        }
    }
}
