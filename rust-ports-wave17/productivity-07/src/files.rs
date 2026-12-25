//! Files made for the user: safe names, known folders, and never a replaced file. Copied from the
//! accepted `data-01` lane, with folders chosen by the user added.
use crate::kit::{self, Fault};
use std::{io::{ErrorKind, Read, Write}, path::{Path, PathBuf}};
use tezbar_extension_sdk::ExtensionContext;

/// The Downloads folder. Test builds use only the folder the test names.
#[cfg(not(feature = "fixture-network"))]
pub fn downloads() -> Option<PathBuf> {
    dirs::download_dir()
}

#[cfg(not(feature = "fixture-network"))]
pub fn desktop() -> Option<PathBuf> {
    dirs::desktop_dir()
}

#[cfg(feature = "fixture-network")]
pub fn downloads() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_DOWNLOADS").map(PathBuf::from).filter(|folder| folder.is_absolute())
}

#[cfg(feature = "fixture-network")]
pub fn desktop() -> Option<PathBuf> {
    downloads()
}

/// A file name that every system accepts, of at most 60 characters.
pub fn name(title: &str, fallback: &str) -> String {
    let clean: String = title.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let mut short: String = clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    short.truncate(short.trim_end_matches(['.', ' ']).len());
    let short = short.trim_start_matches(['.', ' ']);
    let stem = short.split('.').next().unwrap_or_default().trim().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if short.is_empty() || device { fallback.to_owned() } else { short.to_owned() }
}

/// The names to try for a new file: a number is added when the first one is taken.
pub fn names<'a>(folder: &'a Path, stem: &'a str, ending: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    (1..1000).map(move |number| folder.join(if number == 1 { format!("{stem}{ending}") } else { format!("{stem} {number}{ending}") }))
}

fn write(folder: &Path, stem: &str, ending: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    for path in names(folder, stem, ending) {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if file.write_all(bytes).and_then(|()| file.sync_all()).is_ok() {
                    return Ok(path);
                }
                drop(file);
                let _ = std::fs::remove_file(&path);
                return Err(format!("The file could not be written to {}", folder.display()));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err(format!("{} cannot be written to", folder.display())),
        }
    }
    Err(format!("{} has too many files with this name", folder.display()))
}

/// Saves `bytes` as a new file named after `title` in `folder`.
pub async fn save(folder: PathBuf, title: &str, fallback: &str, ending: &str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let (stem, ending) = (name(title, fallback), ending.to_owned());
    kit::blocking(move || write(&folder, &stem, &ending, &bytes)).await?
}

/// Reads a file the user chose, but not more than `limit` bytes.
pub fn load(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let shown = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let open = std::fs::File::open(path).and_then(|file| Ok((file.metadata()?, file)));
    let (data, file) = open.map_err(|_| format!("“{shown}” cannot be read. It may have been moved."))?;
    if !data.is_file() {
        return Err(format!("“{shown}” is not a file"));
    }
    let mut bytes = vec![];
    let read = file.take(limit + 1).read_to_end(&mut bytes);
    read.map_err(|_| format!("“{shown}” cannot be read"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("“{shown}” is larger than {} MB", limit / 1_000_000));
    }
    Ok(bytes)
}

/// Shows a file in Explorer or Finder.
pub async fn reveal(ctx: &ExtensionContext, path: &Path) -> Result<(), Fault> {
    let path = serde_json::json!({"path": path.to_string_lossy()});
    kit::effect(ctx, "host.shell.reveal", path, "The folder could not be shown").await.map(|_| ())
}

/// The kind of a picture, from its first bytes: MIME type and file ending.
pub fn picture(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    Some(match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => ("image/png", ".png"),
        image::ImageFormat::Jpeg => ("image/jpeg", ".jpg"),
        image::ImageFormat::Gif => ("image/gif", ".gif"),
        image::ImageFormat::WebP => ("image/webp", ".webp"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_everywhere() {
        assert_eq!(name("Мост: часть 1/2?", "x"), "Мост часть 1 2");
        assert_eq!(name("  ../..\\etc ", "x"), "etc");
        for bad in ["", "...", "con", "NUL.txt", "LPT1", "???"] {
            assert_eq!(name(bad, "x"), "x", "{bad}");
        }
        assert_eq!(name(&"😀".repeat(100), "x").chars().count(), 60);
    }

    #[test]
    fn files_are_never_replaced_and_have_a_limit() {
        let folder = tempfile::tempdir().unwrap();
        let first = write(folder.path(), "a", ".txt", b"1").unwrap();
        let second = write(folder.path(), "a", ".txt", b"22").unwrap();
        assert!(first.ends_with("a.txt") && second.ends_with("a 2.txt"));
        assert_eq!((load(&first, 1).unwrap(), load(&second, 1).is_err()), (b"1".to_vec(), true));
        assert!(load(folder.path(), 9).is_err() && load(&folder.path().join("none"), 9).is_err());
    }

    #[test]
    fn pictures_are_known_by_their_bytes() {
        assert_eq!(picture(b"\x89PNG\r\n\x1a\n...."), Some(("image/png", ".png")));
        assert_eq!(picture(b"\xff\xd8\xff\xe0...."), Some(("image/jpeg", ".jpg")));
        assert_eq!((picture(b"<html>"), picture(b"")), (None, None));
    }
}
