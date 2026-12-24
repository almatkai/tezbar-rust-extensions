use crate::core::Kind;
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::Mutex,
};

const MAX_BYTES: u64 = 128;
const FILE_NAME: &str = "search-kind.json";
static SAVE_LANE: Mutex<()> = Mutex::new(());

pub fn load(dir: &Path) -> Result<Option<Kind>, String> {
    let path = dir.join(FILE_NAME);
    let invalid = || "Saved Mastodon search selection is invalid.".to_owned();
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= MAX_BYTES => {
        }
        _ => return Err(invalid()),
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| invalid())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid());
    }
    let value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    Kind::parse(&value).map(Some).map_err(|_| invalid())
}

pub fn save(dir: &Path, kind: Kind) -> Result<(), String> {
    let failed = || "Could not save the Mastodon search selection.".to_owned();
    let _guard = SAVE_LANE.lock().map_err(|_| failed())?;
    if load(dir)? == Some(kind) {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|_| failed())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| failed())?;
    let bytes = serde_json::to_vec(kind.text()).map_err(|_| failed())?;
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| failed())?;
    file.persist(dir.join(FILE_NAME)).map_err(|_| failed())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_selection_and_preserves_invalid_storage() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), None);
        save(dir.path(), Kind::Hashtags).unwrap();
        assert_eq!(load(dir.path()).unwrap(), Some(Kind::Hashtags));
        save(dir.path(), Kind::Accounts).unwrap();
        assert_eq!(load(dir.path()).unwrap(), Some(Kind::Accounts));

        let path = dir.path().join(FILE_NAME);
        for invalid in [b"[null]".to_vec(), vec![b' '; MAX_BYTES as usize + 1]] {
            fs::write(&path, &invalid).unwrap();
            assert!(load(dir.path()).is_err());
            assert!(save(dir.path(), Kind::Hashtags).is_err());
            assert_eq!(fs::read(&path).unwrap(), invalid);
        }
    }
}
