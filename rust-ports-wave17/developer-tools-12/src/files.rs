//! Paths, files that are only read, files that are saved without replacing anything, and public
//! files that are kept after the first download. After the accepted `design-tools-02` lane.
use crate::kit::{self, Fault};
use std::{io::Read, path::{Path, PathBuf}};
use tempfile::TempPath;
use tezbar_port_kit::{ui, web::Request};

/// The published sources of the original extensions at the revision they were ported from.
pub const UPSTREAM: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions";

pub fn home() -> PathBuf {
    let set = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|value| !value.is_empty());
    set.map(PathBuf::from).or_else(dirs::home_dir).unwrap_or_default()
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

/// The bytes of a normal file of at most `limit` bytes. Devices and pipes could block forever.
pub fn read_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let about = std::fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "The file does not exist".to_owned(),
        _ => "The file cannot be read".to_owned(),
    })?;
    if !about.is_file() {
        return Err("This is not a file".into());
    }
    let mut bytes = vec![];
    let file = std::fs::File::open(path).map_err(|_| "The file cannot be read")?;
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|_| "The file cannot be read")?;
    if u64::try_from(bytes.len()).map_or(true, |size| size > limit) {
        return Err(format!("The file is larger than {} MB", limit / 1024 / 1024));
    }
    Ok(bytes)
}

/// The same for a text. A mark at its start that names the encoding is dropped.
pub fn read_text(path: &Path, limit: u64) -> Result<String, String> {
    let text = String::from_utf8(read_bytes(path, limit)?).map_err(|_| "The file is not a UTF-8 text")?;
    Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

/// Turns any text into the first part of a file name.
pub fn safe_stem(raw: &str) -> String {
    let keep = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.');
    let cleaned: String = raw.chars().map(|c| if keep(c) { c } else { '-' }).collect();
    let cleaned = ui::bounded(cleaned.trim_matches(['-', ' ', '.']), 100);
    let cleaned = cleaned.trim_end_matches(['-', ' ', '.']);
    if cleaned.is_empty() { "file".into() } else { cleaned.into() }
}

/// An empty file next to its later place. It disappears unless it is kept.
fn temporary(folder: &Path) -> Result<TempPath, String> {
    let made = tempfile::Builder::new().prefix(".tezbar-").suffix(".part").tempfile_in(folder);
    made.map(tempfile::NamedTempFile::into_temp_path).map_err(|error| format!("The folder cannot be written to: {error}"))
}

/// Saves `bytes` in `folder` under the first free name: "a.zip", "a (2).zip". Existing files are
/// never replaced, even if one appears between the check and the move.
pub fn save(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let mut temp = temporary(folder)?;
    std::fs::write(&temp, bytes).map_err(|error| format!("Could not save the file: {error}"))?;
    for attempt in 1..1000 {
        let number = if attempt == 1 { String::new() } else { format!(" ({attempt})") };
        let target = folder.join(format!("{stem}{number}.{extension}"));
        if target.symlink_metadata().is_ok() {
            continue;
        }
        match temp.persist_noclobber(&target) {
            Ok(()) => {
                readable(&target);
                return Ok(target);
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(format!("Could not save the file: {}", error.error)),
        }
    }
    Err("There are too many files with that name in the folder".into())
}

/// Temporary files are private on macOS; a finished file has the usual rights.
#[cfg(unix)]
fn readable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644));
}

#[cfg(not(unix))]
fn readable(_: &Path) {}

/// A public file that never changes, because its address names one revision.
pub struct Public {
    /// Its name in the extension's own folder. Never from outside.
    pub name: &'static str,
    /// Its place below `UPSTREAM`.
    pub path: &'static str,
    pub limit: usize,
    /// Whether the text is what it should be. Anything else is neither used nor kept.
    pub good: fn(&str) -> bool,
}

/// The text of a public file, from the extension's folder or the network.
pub async fn public(data_dir: &Path, source: &Public) -> Result<String, Fault> {
    let (file, good, limit) = (data_dir.join("package").join(source.name), source.good, source.limit as u64);
    let kept = file.clone();
    if let Some(text) = kit::blocking(move || read_text(&kept, limit).ok().filter(|text| good(text))).await? {
        return Ok(text);
    }
    let url = format!("{UPSTREAM}/{}", source.path);
    let reply = kit::read(|| Request::get(&url).follow().limit(source.limit)).await?;
    if !reply.ok() {
        kit::judge(reply, "The file server")?;
        return Err(kit::unreadable("The file server"));
    }
    let checked = kit::blocking(move || {
        let text = reply.text();
        if !good(&text) {
            return None;
        }
        // Without a kept copy the file is only fetched again next time.
        let keep = || -> Result<(), String> {
            let folder = file.parent().unwrap_or(&file);
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            let temp = temporary(folder)?;
            std::fs::write(&temp, &text).map_err(|error| error.to_string())?;
            temp.persist(&file).map_err(|error| error.to_string())
        };
        let _ = keep();
        Some(text)
    });
    checked.await?.ok_or_else(|| kit::unreadable("The file server"))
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
        for (raw, expected) in [("../../evil", "evil"), ("a:b/c\\d", "a-b-c-d"), ("..", "file"), ("", "file"), ("Проект 🎬", "Проект"), ("name. . ", "name")] {
            assert_eq!(safe_stem(raw), expected, "{raw:?}");
        }
        assert!(safe_stem(&"ж".repeat(5000)).len() <= 100);
    }

    #[test]
    fn files_are_read_with_care_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        std::fs::write(&path, "\u{feff}old").unwrap();
        assert_eq!(save(dir.path(), "a", "zip", b"new").unwrap().file_name().unwrap(), "a (2).zip");
        assert_eq!(read_text(&path, 100).unwrap(), "old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        assert!(read_text(&path, 3).unwrap_err().contains("larger"));
        assert!(read_text(dir.path(), 3).unwrap_err().contains("not a file"));
        assert!(read_text(&dir.path().join("none"), 3).unwrap_err().contains("does not exist"));
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(read_text(&path, 100).unwrap_err().contains("UTF-8"));
        assert!(save(&dir.path().join("none"), "a", "zip", b"new").is_err());
    }
}
