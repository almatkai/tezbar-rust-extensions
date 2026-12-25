//! Where programs and folders are, and the environment that programs expect.
//!
//! Tezbar starts an extension with a short environment: PATH, HOME, USERPROFILE, SYSTEMROOT,
//! WINDIR and the temporary folders. Everything else is worked out here.
use std::ffi::OsString;
use std::path::PathBuf;

/// A build for the protocol tests only finds programs on the PATH that the test made, so it can
/// never start the real WinGet, nvm or Homebrew.
pub const TEST_BUILD: bool = cfg!(feature = "fixture-network");

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).or_else(dirs::home_dir).unwrap_or_default()
}

fn local_data() -> PathBuf {
    variable("LOCALAPPDATA").unwrap_or_else(|| home().join("AppData").join("Local"))
}

fn system_root() -> PathBuf {
    variable("SYSTEMROOT").unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// A folder at the root of the system drive, such as `Program Files`.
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

fn search_path() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> =
        std::env::var_os("PATH").map(|value| std::env::split_paths(&value).collect()).unwrap_or_default();
    if !TEST_BUILD {
        if cfg!(windows) {
            let system = system_root().join("System32");
            folders.push(home().join("scoop").join("shims"));
            folders.push(local_data().join("Microsoft").join("WindowsApps"));
            folders.push(local_data().join("Microsoft").join("WinGet").join("Links"));
            folders.push(system.join("WindowsPowerShell").join("v1.0"));
            folders.push(system);
        } else {
            folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
            folders.push(home().join(".local/share/fnm"));
        }
        folders.push(home().join(".cargo").join("bin"));
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The full path of a program. Never looks in the current folder.
pub fn program(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };
    // Windows' app aliases are links that cannot be opened as files, so only the entry is checked.
    search_path()
        .into_iter()
        .find_map(|folder| endings.iter().map(|end| folder.join(format!("{name}{end}"))).find(|path| path.symlink_metadata().is_ok()))
}

/// A variable the user or an installer set for the account. Tezbar passes only a few on.
#[cfg(windows)]
pub fn account_variable(name: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    if TEST_BUILD {
        return variable(name);
    }
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain([0]).collect::<Vec<u16>>();
    let places = [
        (HKEY_CURRENT_USER, "Environment"),
        (HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
    ];
    variable(name).or_else(|| {
        places.into_iter().find_map(|(root, key)| {
            let (key, name, mut text) = (wide(key), wide(name), [0u16; 2048]);
            let mut size = std::mem::size_of_val(&text) as u32;
            // SAFETY: both names end with a zero, and `size` is the true size of the buffer.
            let code = unsafe {
                RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), text.as_mut_ptr().cast(), &mut size)
            };
            let length = text.iter().position(|unit| *unit == 0)?;
            (code == 0 && length > 0).then(|| OsString::from_wide(&text[..length]).into())
        })
    })
}

#[cfg(not(windows))]
pub fn account_variable(name: &str) -> Option<PathBuf> {
    variable(name)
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
            ("PUBLIC", on_system_drive("Users").join("Public").into_os_string()),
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
    fn missing_things_are_none() {
        assert_eq!(program("tezbar-no-such-program"), None);
        assert_eq!(account_variable("TEZBAR_NO_SUCH_VARIABLE"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_variables_are_complete() {
        let found = environment();
        let value = |name: &str| found.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()).or_else(|| std::env::var_os(name));
        assert!(value("SystemDrive").is_some_and(|v| v.len() == 2), "{:?}", value("SystemDrive"));
        assert!(value("ProgramFiles").is_some_and(|v| std::path::Path::new(&v).is_absolute()));
    }
}
