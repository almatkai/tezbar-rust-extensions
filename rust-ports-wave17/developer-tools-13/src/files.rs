//! Paths, files that are only read, and public files that are kept after the first download. After
//! the accepted `design-tools-02` and `developer-tools-12` lanes.
use crate::kit::{self, Fault};
use std::{io::Read, path::{Path, PathBuf}};
use tezbar_port_kit::web::Request;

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
        let keep = || -> std::io::Result<()> {
            let folder = file.parent().unwrap_or(&file);
            std::fs::create_dir_all(folder)?;
            let temp = tempfile::Builder::new().prefix(".tezbar-").suffix(".part").tempfile_in(folder)?.into_temp_path();
            std::fs::write(&temp, &text)?;
            temp.persist(&file).map_err(|error| error.error)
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
    }

    #[test]
    fn files_are_read_with_care() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "\u{feff}old").unwrap();
        assert_eq!(read_text(&path, 100).unwrap(), "old");
        assert!(read_text(&path, 3).unwrap_err().contains("larger"));
        assert!(read_text(dir.path(), 3).unwrap_err().contains("not a file"));
        assert!(read_text(&dir.path().join("none"), 3).unwrap_err().contains("does not exist"));
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(read_text(&path, 100).unwrap_err().contains("UTF-8"));
    }
}
