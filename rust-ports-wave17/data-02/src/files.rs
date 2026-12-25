//! Files made for the user: a safe name, a known folder, and never a replaced file.
use std::{io::{ErrorKind, Write}, path::{Path, PathBuf}};
use tezbar_extension_sdk::ExtensionContext;
use tezbar_port_kit::ui;

/// The Downloads folder. Test builds use only the folder the test names.
#[cfg(not(feature = "fixture-network"))]
pub fn downloads() -> Option<PathBuf> {
    dirs::download_dir()
}

#[cfg(feature = "fixture-network")]
pub fn downloads() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_W17_DOWNLOADS").map(PathBuf::from).filter(|folder| folder.is_absolute())
}

/// A file name that every system accepts, of at most 80 characters.
fn name(title: &str, fallback: &str) -> String {
    let clean: String = title.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let mut short: String = clean.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    short.truncate(short.trim_end_matches(['.', ' ']).len());
    let short = short.trim_start_matches(['.', ' ']);
    let stem = short.split('.').next().unwrap_or_default().trim().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if short.is_empty() || device { fallback.to_owned() } else { short.to_owned() }
}

/// Saves `bytes` as a new file in `folder`. A number is added when the name is taken.
pub async fn save(folder: PathBuf, title: &str, fallback: &str, ending: &str, bytes: Vec<u8>) -> Result<PathBuf, String> {
    let (stem, ending) = (name(title, fallback), ending.to_owned());
    let work = move || {
        for number in 1..1000 {
            let path = folder.join(if number == 1 { format!("{stem}{ending}") } else { format!("{stem} {number}{ending}") });
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    return file.write_all(&bytes).and_then(|()| file.sync_all()).map(|()| path.clone()).map_err(|_| {
                        let _ = std::fs::remove_file(&path);
                        "The file could not be written completely, so it was removed. Check the free space.".to_owned()
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(_) => return Err("The folder for the file does not exist or cannot be written to".to_owned()),
            }
        }
        Err("The folder has too many files with this name".to_owned())
    };
    tokio::task::spawn_blocking(work).await.map_err(|_| "Saving the file was interrupted")?
}

/// Shows a file in Explorer or Finder.
pub async fn reveal(ctx: &ExtensionContext, path: &Path) -> Result<(), String> {
    let reply = ctx.host("host.shell.reveal", serde_json::json!({"path": path.to_string_lossy()})).await?;
    ui::checked(reply, "The file is saved, but its folder could not be shown").map(|_| ())
}

pub fn label(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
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
        assert_eq!(name(&"😀".repeat(100), "x").chars().count(), 80);
    }
}
