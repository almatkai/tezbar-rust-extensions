//! File names, places and downloads.
use crate::jobs::Job;
use std::{path::{Path, PathBuf}, sync::OnceLock, time::Duration};
use tempfile::TempPath;
use tezbar_port_kit::ui;
use tokio::io::AsyncWriteExt;

/// Runs file work off the protocol thread.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "The file operation failed unexpectedly")?
}

fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim().trim_matches('"');
    match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let home = dirs::home_dir().unwrap_or_default();
            rest.split(['/', '\\']).filter(|part| !part.is_empty()).fold(home, |path, part| path.join(part))
        }
        _ => PathBuf::from(raw),
    }
}

/// Test builds never write to the real folder.
fn downloads() -> Option<PathBuf> {
    if cfg!(feature = "fixture-network") {
        return std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS").map(PathBuf::from);
    }
    dirs::download_dir()
}

/// The folder of a setting, or Downloads when it is empty. It is created if needed.
pub async fn folder(setting: &str) -> Result<PathBuf, String> {
    let chosen = expand_home(setting);
    let folder = if chosen.as_os_str().is_empty() { downloads().ok_or("Your Downloads folder could not be found")? } else { chosen };
    if !folder.is_absolute() {
        return Err("The download folder in the settings must be a full path".into());
    }
    blocking(move || {
        std::fs::create_dir_all(&folder).map_err(|error| format!("The download folder cannot be used: {error}"))?;
        Ok(folder)
    })
    .await
}

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1000.0 {
            return if unit == "B" { format!("{bytes} B") } else { format!("{value:.1} {unit}") };
        }
        value /= 1000.0;
    }
    format!("{value:.1} TB")
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// Turns any text, including a hostile name from the network, into one plain file name.
pub fn safe_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).find(|part| !part.trim().is_empty()).unwrap_or_default();
    let cleaned: String = last
        .chars()
        // Bidirectional and zero-width marks can disguise an extension.
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let (stem, extension) = split_name(cleaned.trim().trim_end_matches(['.', ' ']));
    let (mut stem, extension) = (ui::bounded(stem, 150), ui::bounded(extension, 30));
    let device = stem.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let numbered = |prefix: &str| device.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()));
    if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        stem.insert(0, '_');
    }
    if stem.is_empty() || stem.chars().all(|c| c == '.') {
        stem = "file".into();
    }
    if extension.is_empty() { stem } else { format!("{stem}.{extension}") }
}

/// `("archive.tar", "gz")`; a leading dot belongs to the name.
pub fn split_name(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, extension),
        _ => (name, ""),
    }
}

/// An empty file next to its later place. It disappears unless it is given to `place`.
pub fn temporary(folder: &Path, extension: &str) -> Result<TempPath, String> {
    let suffix = if extension.is_empty() { String::new() } else { format!(".{extension}") };
    let made = tempfile::Builder::new().prefix(".tezbar-").suffix(&suffix).tempfile_in(folder);
    made.map(tempfile::NamedTempFile::into_temp_path).map_err(|error| format!("The folder cannot be written to: {error}"))
}

/// Moves a finished temporary file into `folder` under the first free name: "a.txt", "a (2).txt".
/// Existing files are never replaced, even if one appears between the check and the move.
pub fn place(mut temp: TempPath, folder: &Path, name: &str) -> Result<PathBuf, String> {
    let (stem, extension) = split_name(name);
    let dot = if extension.is_empty() { "" } else { "." };
    for attempt in 1..1000 {
        let number = if attempt == 1 { String::new() } else { format!(" ({attempt})") };
        let target = folder.join(format!("{stem}{number}{dot}{extension}"));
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

pub async fn save(folder: &Path, name: &str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let (folder, name) = (folder.to_owned(), name.to_owned());
    blocking(move || {
        let temp = temporary(&folder, "part")?;
        std::fs::write(&temp, bytes).map_err(|error| format!("Could not save the file: {error}"))?;
        place(temp, &folder, &name)
    })
    .await
}

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let made = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(3))
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(30))
            .https_only(!cfg!(feature = "fixture-network"))
            .user_agent("Tezbar-Extension/0.1")
            .build()
            .ok()
    });
    made.as_ref().ok_or_else(|| "Could not start the HTTP client".into())
}

/// Tests send every request to a local server instead of the real host.
fn route(url: &str) -> String {
    #[cfg(feature = "fixture-network")]
    if let Ok(origin) = std::env::var("TEZBAR_PORT_FIXTURE_ORIGIN") {
        return url.replacen("https://", &format!("{origin}/"), 1);
    }
    url.to_owned()
}

/// A downloaded file that has no name yet, and its content type.
pub struct Fetched {
    pub temp: TempPath,
    pub mime: String,
}

/// Streams an address into `folder`. A stopped or failed download leaves nothing behind.
/// Messages do not contain the address, since it can carry a signature.
pub async fn fetch(url: &str, folder: &Path, most: u64, job: Option<&Job>) -> Result<Fetched, String> {
    if !url.starts_with("https://") {
        return Err("Only secure web addresses are supported".into());
    }
    let request = client()?.get(route(url)).send().await;
    let mut response = request.map_err(|_| "Could not reach the service. Check your connection.")?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        return Err(match status {
            403 | 410 => format!("The download address has expired (HTTP {status}). Refresh and try again."),
            _ => format!("The download was refused (HTTP {status})"),
        });
    }
    let mime = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let expected = response.content_length();
    if expected.is_some_and(|size| size > most) {
        return Err("The file is too large".into());
    }
    let unwritable = |error: std::io::Error| format!("Could not save the file: {error}");
    let temp = temporary(folder, "part")?;
    let mut file = tokio::fs::File::create(&temp).await.map_err(unwritable)?;
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped during the download")? {
        written += chunk.len() as u64;
        if written > most {
            return Err("The file is too large".into());
        }
        file.write_all(&chunk).await.map_err(unwritable)?;
        if let (Some(job), Some(size)) = (job, expected.filter(|size| *size > 0)) {
            job.progress(written as f64 / size as f64);
        }
    }
    file.flush().await.map_err(unwritable)?;
    // Windows cannot rename a file that is still open.
    drop(file.into_std().await);
    if expected.is_some_and(|size| size != written) {
        return Err("The download was incomplete. Try again.".into());
    }
    Ok(Fetched { temp, mime })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_become_plain_file_names() {
        for (raw, expected) in [
            ("../../Windows/evil.exe", "evil.exe"),
            ("C:\\Users\\x\\a.txt", "a.txt"),
            ("..", "file"),
            ("", "file"),
            ("con", "_con"),
            ("COM1.log", "_COM1.log"),
            ("command.txt", "command.txt"),
            ("stream.txt:hidden", "stream.txt_hidden"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"),
            ("name. . ", "name"),
            ("отчёт 📄.pdf", "отчёт 📄.pdf"),
            (".gitignore", ".gitignore"),
        ] {
            assert_eq!(safe_name(raw), expected, "{raw:?}");
        }
        let long = safe_name(&format!("{}.jpeg", "ж".repeat(5000)));
        assert!(long.len() < 200 && long.ends_with(".jpeg"), "{long}");
    }

    #[test]
    fn placing_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old").unwrap();
        let temp = temporary(dir.path(), "txt").unwrap();
        std::fs::write(&temp, "new").unwrap();
        let placed = place(temp, dir.path(), "a.txt").unwrap();
        assert_eq!(placed.file_name().unwrap(), "a (2).txt");
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "old");
        drop(temporary(dir.path(), "").unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn sizes_and_home_folders_read_naturally() {
        assert_eq!([999, 1_500_000, u64::MAX].map(size), ["999 B", "1.5 MB", "18446744.1 TB"]);
        assert_eq!(expand_home("~/Downloads"), dirs::home_dir().unwrap().join("Downloads"));
        assert_eq!(expand_home("~name"), PathBuf::from("~name"));
        assert_eq!((plural(1, "file"), plural(0, "file")), ("1 file".into(), "0 files".into()));
    }
}
