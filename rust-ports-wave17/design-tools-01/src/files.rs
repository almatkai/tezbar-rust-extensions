//! File names, saved files, and public files that are kept after the first download.
use crate::kit::{self, Fault};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use tempfile::TempPath;
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::{ui, web};

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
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
fn temporary(folder: &Path) -> Result<TempPath, String> {
    let made = tempfile::Builder::new().prefix(".tezbar-").suffix(".part").tempfile_in(folder);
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

/// Saves a new file in `folder`, which is created if needed. `stem` has to come from `safe_stem`.
pub async fn save(folder: PathBuf, stem: String, extension: &'static str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    blocking(move || {
        std::fs::create_dir_all(&folder).map_err(|error| format!("The folder cannot be used: {error}"))?;
        let temp = temporary(&folder)?;
        std::fs::write(&temp, bytes).map_err(|error| format!("Could not save the file: {error}"))?;
        place(temp, &folder, &stem, extension)
    })
    .await
}

/// A file of a public package server.
pub struct Public {
    /// Its name in the extension's own folder. Never from outside.
    pub name: &'static str,
    pub url: &'static str,
    pub limit: usize,
    /// Kept files are fetched again after this many days.
    pub days: u64,
    /// Whether the text is what it should be. Anything else is neither used nor kept.
    pub good: fn(&str) -> bool,
}

/// The text of a public file, from the extension's folder or the network. `again` skips the kept one.
pub async fn public(ctx: &ExtensionContext, source: &Public, again: bool) -> Result<String, Fault> {
    let file = ctx.paths.data_dir.join("package").join(source.name);
    let kept = {
        let file = file.clone();
        blocking(move || {
            let changed = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
            let age = changed.map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
            Ok(std::fs::read_to_string(&file).ok().zip(age))
        })
        .await?
        .filter(|(text, _)| (source.good)(text))
    };
    if let Some((text, age)) = &kept {
        if *age < Duration::from_secs(source.days * 86_400) && !again {
            return Ok(text.clone());
        }
    }
    let reply = kit::read(|| web::Request::get(source.url).follow().limit(source.limit).timeout(60)).await;
    let fault = match reply {
        Ok(reply) if reply.ok() => {
            let text = reply.text();
            if (source.good)(&text) {
                keep(file, text.clone()).await?;
                return Ok(text);
            }
            Fault::titled("Unreadable Answer", "The package server sent something unexpected. Try again later.")
        }
        Ok(reply) => kit::refused(reply.status, "The package server"),
        Err(error) => Fault::titled("No Connection", error),
    };
    // An older file is better than none.
    match kept {
        Some((text, _)) if !again => Ok(text),
        _ => Err(fault),
    }
}

async fn keep(file: PathBuf, text: String) -> Result<(), String> {
    blocking(move || {
        let failed = |error: std::io::Error| format!("Could not keep the downloaded file: {error}");
        let folder = file.parent().unwrap_or(&file);
        std::fs::create_dir_all(folder).map_err(failed)?;
        let temp = temporary(folder)?;
        std::fs::write(&temp, text).map_err(failed)?;
        temp.persist(&file).map_err(|error| failed(error.error))
    })
    .await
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
        let temp = temporary(dir.path()).unwrap();
        std::fs::write(&temp, "new").unwrap();
        let placed = place(temp, dir.path(), "a", "svg").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a (2).svg");
        assert_eq!(std::fs::read_to_string(dir.path().join("a.svg")).unwrap(), "old");
        drop(temporary(dir.path()).unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
