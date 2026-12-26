//! File names, saved files, and public files that are kept after the first download.
use crate::kit::{self, Fault};
use std::path::{Path, PathBuf};
use tempfile::TempPath;
use tezbar_port_kit::{ui, web};

/// Runs file work and long calculations off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The work was interrupted")?
}

/// The Downloads folder of this user. Test builds never write to the real one.
pub fn downloads() -> Result<PathBuf, String> {
    let folder = if cfg!(feature = "fixture-network") {
        std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS").map(PathBuf::from)
    } else {
        dirs::download_dir()
    };
    folder.ok_or_else(|| "Your Downloads folder could not be found".into())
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
pub fn temporary(folder: &Path, suffix: &str) -> Result<TempPath, String> {
    let made = tempfile::Builder::new().prefix(".tezbar-").suffix(suffix).tempfile_in(folder);
    made.map(tempfile::NamedTempFile::into_temp_path).map_err(|error| format!("The folder cannot be written to: {error}"))
}

/// Moves a finished temporary file into `folder` under the first free name: "a.svg", "a (2).svg".
/// Existing files are never replaced, even if one appears between the check and the move.
fn place(mut temp: TempPath, folder: &Path, stem: &str, extension: &str) -> Result<PathBuf, String> {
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

/// Saves a new file in the Downloads folder and answers its name.
pub async fn download(name: &str, extension: &'static str, bytes: Vec<u8>) -> Result<String, String> {
    let (folder, stem) = (downloads()?, safe_stem(name));
    let saved = blocking(move || {
        std::fs::create_dir_all(&folder).map_err(|error| format!("The folder cannot be used: {error}"))?;
        let temp = temporary(&folder, ".part")?;
        std::fs::write(&temp, bytes).map_err(|error| format!("Could not save the file: {error}"))?;
        place(temp, &folder, &stem, extension)
    });
    Ok(saved.await?.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
}

/// A public file that never changes, because its address names one revision.
#[derive(Clone)]
pub struct Public {
    /// Its name in the extension's own folder. Never from outside.
    pub name: String,
    pub url: String,
    pub limit: usize,
    /// Whether the text is what it should be. Anything else is neither used nor kept.
    pub good: fn(&str) -> bool,
}

/// The text of a public file, from the extension's folder or the network.
pub async fn public(data_dir: &Path, source: &Public) -> Result<String, Fault> {
    let file = data_dir.join("package").join(&source.name);
    let (kept, good) = (file.clone(), source.good);
    if let Some(text) = blocking(move || Ok(std::fs::read_to_string(kept).ok().filter(|text| good(text)))).await? {
        return Ok(text);
    }
    let reply = kit::read(|| web::Request::get(&source.url).follow().limit(source.limit).timeout(90)).await;
    let reply = reply.map_err(|error| Fault::titled("No Connection", error))?;
    if !reply.ok() {
        return Err(kit::refused(reply.status, "The file server"));
    }
    let checked = blocking(move || {
        let text = reply.text();
        if !good(&text) {
            return Ok(None);
        }
        let failed = |error: std::io::Error| format!("Could not keep the downloaded file: {error}");
        let folder = file.parent().unwrap_or(&file);
        std::fs::create_dir_all(folder).map_err(failed)?;
        let temp = temporary(folder, ".part")?;
        std::fs::write(&temp, &text).map_err(failed)?;
        temp.persist(&file).map_err(|error| failed(error.error))?;
        Ok(Some(text))
    });
    checked.await?.ok_or_else(|| kit::unreadable("The file server"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_text_becomes_a_plain_name() {
        for (raw, expected) in [("../../evil", "evil"), ("a:b/c\\d", "a-b-c-d"), ("..", "file"), ("", "file"), ("Аватар 🎬", "Аватар"), ("name. . ", "name")] {
            assert_eq!(safe_stem(raw), expected, "{raw:?}");
        }
        assert!(safe_stem(&"ж".repeat(5000)).len() <= 100);
    }

    #[test]
    fn placing_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.svg"), "old").unwrap();
        let temp = temporary(dir.path(), ".part").unwrap();
        std::fs::write(&temp, "new").unwrap();
        let placed = place(temp, dir.path(), "a", "svg").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a (2).svg");
        assert_eq!(std::fs::read_to_string(dir.path().join("a.svg")).unwrap(), "old");
        drop(temporary(dir.path(), ".part").unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
