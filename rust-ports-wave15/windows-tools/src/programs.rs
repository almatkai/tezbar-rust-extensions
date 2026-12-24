//! Finding an installed program: PATH, Scoop, the registry, the usual folders, the Start menu.
use crate::{
    places,
    registry::{self, Hive},
};
use std::path::{Path, PathBuf};

pub struct Wanted {
    /// The file, in lower case.
    pub file: &'static str,
    pub scoop: &'static str,
    /// The folder below `Program Files`, also the name of the Start menu shortcut.
    pub name: &'static str,
    pub uninstall: &'static str,
}

const MICROSOFT: [&str; 2] = [r"SOFTWARE\Microsoft\Windows\CurrentVersion", r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion"];

/// The program that the user chose, or the one that is installed.
pub fn resolve(chosen: &str, wanted: &Wanted) -> Result<PathBuf, String> {
    if chosen.is_empty() {
        return find(wanted).ok_or_else(|| {
            format!("Install {0}, or choose {1} in the extension settings. Searched: PATH, Scoop, the registry, Program Files and the Start menu.", wanted.name, wanted.file)
        });
    }
    let path = PathBuf::from(places::expand(chosen));
    let path = if path.is_dir() { path.join(wanted.file) } else { path };
    if !path.is_absolute() || !places::present(&path) {
        return Err(format!("{} does not exist. Choose {} in the extension settings.", path.display(), wanted.file));
    }
    Ok(behind_shim(path))
}

pub fn find(wanted: &Wanted) -> Option<PathBuf> {
    places::program(wanted.file)
        .or_else(|| in_scoop(wanted))
        .or_else(|| in_registry(wanted))
        .or_else(|| {
            let mut folders = places::program_files().to_vec();
            folders.push(places::local_data().join("Programs"));
            folders.into_iter().map(|folder| folder.join(wanted.name).join(wanted.file)).find(|path| path.is_file())
        })
        .or_else(|| in_start_menu(wanted))
        .map(behind_shim)
}

fn text(hive: Hive, key: &str, name: &str) -> Option<String> {
    let text = registry::value(hive, key, name).ok().flatten()?;
    let text = text.trim().trim_matches('"').trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `path` when it is the wanted program and exists.
fn checked(path: PathBuf, wanted: &Wanted) -> Option<PathBuf> {
    (path.is_absolute() && places::name(&path).eq_ignore_ascii_case(wanted.file) && path.is_file()).then_some(path)
}

fn in_scoop(wanted: &Wanted) -> Option<PathBuf> {
    let roots = [
        text(Hive::User, "Environment", "SCOOP").map(PathBuf::from),
        Some(places::home().join("scoop")),
        text(Hive::Machine, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment", "SCOOP_GLOBAL").map(PathBuf::from),
        Some(places::machine("ProgramData").join("scoop")),
    ];
    let place = |root: PathBuf| root.join("apps").join(wanted.scoop).join("current").join(wanted.file);
    roots.into_iter().flatten().map(place).find(|path| path.is_file())
}

fn in_registry(wanted: &Wanted) -> Option<PathBuf> {
    let keys = || {
        [Hive::Machine, Hive::User].into_iter().flat_map(|hive| MICROSOFT.iter().map(move |base| (hive, *base)))
    };
    let registered = keys().find_map(|(hive, base)| {
        let key = format!(r"{base}\App Paths\{}", wanted.file);
        let program = text(hive, &key, "").and_then(|path| checked(path.into(), wanted));
        program.or_else(|| checked(Path::new(&text(hive, &key, "Path")?).join(wanted.file), wanted))
    });
    registered
        .or_else(|| {
            // Windows Installer notes each folder that it made as the name of a value.
            MICROSOFT.iter().find_map(|base| {
                let folders = registry::names(Hive::Machine, &format!(r"{base}\Installer\Folders")).ok()?;
                let folders = folders.iter().map(Path::new).filter(|f| places::name(f).eq_ignore_ascii_case(wanted.name));
                folders.map(|folder| folder.join(wanted.file)).find_map(|path| checked(path, wanted))
            })
        })
        .or_else(|| {
            keys().find_map(|(hive, base)| {
                let key = format!(r"{base}\Uninstall\{}", wanted.uninstall);
                let icon = text(hive, &key, "DisplayIcon").and_then(|icon| checked(without_index(&icon).into(), wanted));
                icon.or_else(|| checked(Path::new(&text(hive, &key, "InstallLocation")?).join(wanted.file), wanted))
            })
        })
}

/// `app.exe,0` names a picture inside `app.exe`.
fn without_index(icon: &str) -> &str {
    let split = icon.rsplit_once(',').filter(|(_, index)| index.trim().parse::<i32>().is_ok());
    split.map_or(icon, |(path, _)| path).trim().trim_matches('"')
}

fn in_start_menu(wanted: &Wanted) -> Option<PathBuf> {
    let menu = |root: PathBuf| root.join("Microsoft").join("Windows").join("Start Menu").join("Programs");
    let shortcut = format!("{}.lnk", wanted.name);
    [places::machine("ProgramData"), places::roaming_data()]
        .into_iter()
        .flat_map(|root| shortcuts(&menu(root), &shortcut, 3))
        .find_map(|path| {
            let small = path.metadata().is_ok_and(|about| about.len() < 1 << 20);
            let bytes = std::fs::read(&path).ok().filter(|_| small)?;
            checked(target(&bytes)?.into(), wanted)
        })
}

fn shortcuts(folder: &Path, wanted: &str, depth: usize) -> Vec<PathBuf> {
    let mut found = vec![];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if depth > 0 {
                found.extend(shortcuts(&path, wanted, depth - 1));
            }
        } else if places::name(&path).eq_ignore_ascii_case(wanted) {
            found.push(path);
        }
    }
    found
}

/// The file that a Windows shortcut points to, from its "link info" part.
fn target(link: &[u8]) -> Option<String> {
    let number = |at: usize| Some(u32::from_le_bytes(link.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize);
    let flags = number(20)?;
    if number(0)? != 76 || flags & 2 == 0 {
        return None;
    }
    let mut info = 76;
    if flags & 1 != 0 {
        info += 2 + usize::from(u16::from_le_bytes(link.get(76..78)?.try_into().ok()?));
    }
    // Bit 0: the target is on a drive of this computer.
    if number(info + 8)? & 1 == 0 {
        return None;
    }
    let narrow = |field: usize| {
        let bytes = link.get(info.checked_add(number(info + field)?)?..)?;
        Some(ansi(bytes.split(|b| *b == 0).next()?))
    };
    let broad = |field: usize| {
        let bytes = link.get(info.checked_add(number(info + field)?)?..)?;
        let units = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair));
        Some(String::from_utf16_lossy(&units.take_while(|unit| *unit != 0).collect::<Vec<_>>()))
    };
    let (base, rest) = if number(info + 4)? >= 36 { (broad(28)?, broad(32)?) } else { (narrow(16)?, narrow(24)?) };
    Some(base + &rest)
}

/// Text in the code page that this Windows uses for old programs.
pub fn ansi(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP};
    let mut units = vec![0u16; bytes.len()];
    if bytes.is_empty() {
        return String::new();
    }
    // SAFETY: both buffers are as long as stated; no code page needs more units than bytes.
    let length = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), bytes.len() as i32, units.as_mut_ptr(), units.len() as i32) };
    String::from_utf16_lossy(units.get(..length.max(0) as usize).unwrap_or_default())
}

/// PuTTY and WinSCP write special characters of a name as `%XX`, one for each byte. Older versions
/// use the code page of Windows instead of UTF-8.
pub fn unescape(stored: &str) -> String {
    let (raw, mut bytes, mut at) = (stored.as_bytes(), vec![], 0);
    while let Some(&byte) = raw.get(at) {
        let digits = raw.get(at + 1..at + 3).filter(|_| byte == b'%').and_then(|pair| std::str::from_utf8(pair).ok());
        match digits.filter(|pair| !pair.starts_with('+')).and_then(|pair| u8::from_str_radix(pair, 16).ok()) {
            Some(decoded) => {
                bytes.push(decoded);
                at += 3;
            }
            None => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|wrong| ansi(wrong.as_bytes()))
}

/// Scoop puts small starters on the PATH; a text file next to each names the real program. Settings
/// lie next to the real one.
fn behind_shim(path: PathBuf) -> PathBuf {
    let Ok(text) = std::fs::read_to_string(path.with_extension("shim")) else { return path };
    let real = text.lines().filter_map(|line| line.split_once('=')).find(|(key, _)| key.trim().eq_ignore_ascii_case("path"));
    let real = real.map(|(_, value)| PathBuf::from(value.trim().trim_matches('"')));
    real.filter(|real| real.is_absolute() && real.is_file()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal shortcut: a header, one item id list, and the link info.
    fn link(base: &str, broad: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; 76];
        bytes[0] = 76;
        bytes[20] = 3;
        bytes.extend([4, 0, 9, 9, 9, 9]);
        let head: u32 = if broad { 36 } else { 28 };
        let mut info = vec![];
        for field in [0, head, 1, 0, head, 0, head + 1] {
            info.extend(field.to_le_bytes());
        }
        if broad {
            let text: Vec<u8> = base.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes).collect();
            info.extend((head + 2).to_le_bytes());
            info.extend((head + 2 + text.len() as u32 - 2).to_le_bytes());
            info.extend([0, 0]);
            info.extend(text);
        } else {
            info.truncate(24);
            info.extend((head + base.len() as u32).to_le_bytes());
            info.extend(base.bytes());
            info.push(0);
        }
        bytes.extend(info);
        bytes
    }

    #[test]
    fn shortcuts_name_their_target() {
        assert_eq!(target(&link(r"C:\Tools\putty.exe", false)).as_deref(), Some(r"C:\Tools\putty.exe"));
        assert_eq!(target(&link(r"D:\Программы\putty.exe", true)).as_deref(), Some(r"D:\Программы\putty.exe"));
        let whole = link(r"C:\x.exe", true);
        for cut in 0..whole.len() {
            target(&whole[..cut]);
        }
        assert_eq!(target(&[0xff; 200]), None);
        assert_eq!(target(b""), None);
    }

    #[test]
    fn an_icon_index_is_dropped() {
        assert_eq!(without_index(r"C:\a\putty.exe,0"), r"C:\a\putty.exe");
        assert_eq!(without_index("\"C:\\a,b\\putty.exe\",-101"), r"C:\a,b\putty.exe");
        assert_eq!(without_index(r"C:\a,b\putty.exe"), r"C:\a,b\putty.exe");
    }

    #[test]
    fn a_shim_leads_to_the_real_program() {
        let temp = tempfile::tempdir().unwrap();
        let (shim, real) = (temp.path().join("tool.exe"), temp.path().join("real.exe"));
        std::fs::write(&shim, "").unwrap();
        assert_eq!(behind_shim(shim.clone()), shim);
        std::fs::write(temp.path().join("tool.shim"), format!("path = \"{}\"\r\nargs = x", real.display())).unwrap();
        assert_eq!(behind_shim(shim.clone()), shim);
        std::fs::write(&real, "").unwrap();
        assert_eq!(behind_shim(shim), real);
    }

    #[test]
    fn stored_names_are_decoded() {
        assert_eq!(unescape("Default%20Settings"), "Default Settings");
        assert_eq!(unescape("%D1%81%D0%B5%D1%80%D0%B2%D0%B5%D1%80"), "сервер");
        assert_eq!(unescape("100%"), "100%");
        assert_eq!(unescape("a%2"), "a%2");
        assert_eq!(unescape("%zz%+1%25"), "%zz%+1%");
        assert_eq!(unescape("🚀%20x"), "🚀 x");
        // Not UTF-8, so the code page of this Windows decides, and the escapes are gone.
        assert!(!unescape("B%FCro").contains('%'));
    }

    #[test]
    fn old_text_is_read_in_the_code_page_of_windows() {
        assert_eq!((ansi(b""), ansi(b"C:\\x")), (String::new(), "C:\\x".into()));
    }
}
