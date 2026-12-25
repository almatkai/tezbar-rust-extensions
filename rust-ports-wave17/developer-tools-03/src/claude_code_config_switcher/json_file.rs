//! Careful changes to JSON files that belong to other programs.
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

const LARGEST: usize = 64 * 1024 * 1024;

fn name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.len() > LARGEST => Err(format!("{} is too large", name(path))),
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(format!("{} cannot be read", name(path))),
    }
}

/// A file with something other than an object is never treated as an empty one.
fn parse(path: &Path, bytes: Option<&[u8]>) -> Result<Value, String> {
    let text = bytes.unwrap_or_default();
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
    if text.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(text) {
        Ok(value) if value.is_object() => Ok(value),
        _ => Err(format!("{} is not valid JSON. Repair it first; nothing was changed.", name(path))),
    }
}

/// The content, `{}` when there is no such file.
pub fn read(path: &Path) -> Result<Value, String> {
    parse(path, bytes(path)?.as_deref())
}

/// Changes the file in one step. If another program writes it at the same moment, the change is
/// repeated on the newer content.
pub fn change<T>(path: &Path, mut edit: impl FnMut(&mut Value) -> Result<T, String>) -> Result<T, String> {
    if !path.is_absolute() {
        return Err("The path in the extension settings must be a full path".into());
    }
    // A link, for example into a folder with dotfiles, stays a link.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let failed = |_| format!("{} cannot be written", name(&path));
    for _ in 0..5 {
        let before = bytes(&path)?;
        let mut value = parse(&path, before.as_deref())?;
        let result = edit(&mut value)?;
        let mut text = serde_json::to_vec_pretty(&value).map_err(|_| "The new content is not valid")?;
        text.push(b'\n');
        let folder = path.parent().ok_or("The path in the extension settings is not a file")?;
        std::fs::create_dir_all(folder).map_err(failed)?;
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
        file.write_all(&text).and_then(|()| file.as_file().sync_all()).map_err(failed)?;
        if let Ok(old) = std::fs::metadata(&path) {
            let _ = file.as_file().set_permissions(old.permissions());
        }
        if bytes(&path)? != before {
            continue;
        }
        file.persist(&path).map_err(|error| failed(error.error))?;
        return Ok(result);
    }
    Err(format!("Another program keeps changing {}. Try again.", name(&path)))
}

/// Copies the file next to itself. `None` when there is nothing to copy.
pub fn back_up(path: &Path) -> Result<Option<PathBuf>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let stamp = chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S-%3fZ");
    let copy = path.with_file_name(format!("{}.backup-{stamp}", name(path)));
    std::fs::copy(path, &copy).map_err(|_| "The backup could not be written. Nothing was changed.")?;
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_keeps_the_order_and_everything_else() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("deep/a.json");
        change(&path, |v| Ok(v["z"] = json!("Привет 👋"))).unwrap();
        std::fs::write(&path, "\u{feff}{\"z\":0.1,\"a\":[1],\"m\":12345678901234567890}").unwrap();
        change(&path, |v| Ok(v["b"] = json!(true))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.split_whitespace().collect::<String>(), "{\"z\":0.1,\"a\":[1],\"m\":12345678901234567890,\"b\":true}");
        let copy = back_up(&path).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), text);
        assert_eq!(back_up(&folder.path().join("none")).unwrap(), None);
    }

    #[test]
    fn a_damaged_file_stays_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.json");
        for damaged in ["{\"a\":", "[1]", "words"] {
            std::fs::write(&path, damaged).unwrap();
            assert!(change(&path, |v| Ok(v["b"] = json!(1))).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
        }
        assert!(change(Path::new("~/a.json"), |_| Ok(())).is_err());
    }

    #[test]
    fn a_write_of_another_program_is_not_lost() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.json");
        std::fs::write(&path, "{}").unwrap();
        let mut rounds = 0;
        change(&path, |value| {
            rounds += 1;
            if rounds == 1 {
                std::fs::write(&path, "{\"other\":1}").unwrap();
            }
            value["own"] = json!(2);
            Ok(())
        })
        .unwrap();
        assert_eq!((rounds, read(&path).unwrap()), (2, json!({"other": 1, "own": 2})));
    }
}
