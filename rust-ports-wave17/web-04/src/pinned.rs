//! Files of the original extensions, read at one fixed commit and kept for use without a network.
//! Nothing of them is part of this package.
use crate::{kit::{self, Fault}, net::Service};
use std::{io::Write, path::Path};
use tezbar_port_kit::web;

const BASE: &str = "https://raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions";

/// A file name from a downloaded list may name a file, and nothing else.
pub fn plain_name(name: &str) -> bool {
    !name.starts_with('.') && (1..=100).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// The bytes of `path` below the original's folder of extensions. What `good` refuses is neither
/// used nor kept.
pub async fn file(folder: &Path, path: &str, limit: usize, good: fn(&[u8]) -> bool) -> Result<Vec<u8>, Fault> {
    let kept = folder.join("package").join(path.replace('/', "--"));
    let place = kept.clone();
    let found = kit::blocking(move || std::fs::read(place).ok().filter(|bytes| good(bytes))).await?;
    if let Some(bytes) = found {
        return Ok(bytes);
    }
    let service = Service { name: "GitHub, where the original keeps its data,", reason: |_| None, secret: String::new() };
    let reply = service.ask(|| web::Request::get(format!("{BASE}/{path}")).limit(limit).timeout(20)).await?;
    if !reply.ok() {
        return Err(service.refused(&reply));
    }
    if !good(&reply.body) {
        return Err(service.strange());
    }
    let bytes = reply.body;
    kit::blocking(move || {
        // A file that cannot be kept is only loaded again the next time.
        let _ = keep(&kept, &bytes);
        bytes
    })
    .await
    .map_err(Fault::from)
}

fn keep(place: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = place.parent().unwrap_or(place);
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(bytes)?;
    temp.persist(place)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_a_list_stay_in_their_folder() {
        assert!(plain_name("blind_small.png") && plain_name("4-up-liquidation.png"));
        for bad in ["", ".png", "../a.png", "a/b.png", "a\\b.png", "a b.png", "C:x.png", "ж.png", &"a".repeat(101)] {
            assert!(!plain_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_kept_file_replaces_the_old_one() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("package").join("a--b.json");
        keep(&place, b"1").unwrap();
        keep(&place, b"22").unwrap();
        assert_eq!(std::fs::read(&place).unwrap(), b"22");
        assert_eq!(std::fs::read_dir(place.parent().unwrap()).unwrap().count(), 1);
    }
}
