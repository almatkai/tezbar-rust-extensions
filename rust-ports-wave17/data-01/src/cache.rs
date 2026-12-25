//! Public data that rarely changes, kept in memory and in the extension's own folder.
use crate::kit::Fault;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tezbar_extension_sdk::ExtensionContext;

const DAY: u64 = 86_400;
/// Files kept, and answers kept in memory.
const FILES: usize = 200;
const ANSWERS: usize = 40;

type Kept = HashMap<String, (u64, Arc<Value>)>;

static MEMORY: Mutex<Option<Kept>> = Mutex::new(None);

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// A clock that was set back does not keep old data for ever.
fn fresh(at: u64, days: u64) -> bool {
    let now = now();
    at <= now && now - at < days.saturating_mul(DAY)
}

fn memory<T>(work: impl FnOnce(&mut Kept) -> T) -> T {
    let mut guard = MEMORY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    work(guard.get_or_insert_with(HashMap::new))
}

fn remember(key: &str, at: u64, value: &Arc<Value>) {
    memory(|kept| {
        if kept.len() >= ANSWERS {
            let oldest = kept.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone());
            oldest.map(|key| kept.remove(&key));
        }
        kept.insert(key.to_owned(), (at, value.clone()));
    });
}

fn load(path: &Path) -> Option<(u64, Value)> {
    let mut saved: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some((saved["at"].as_u64()?, saved.get_mut("value")?.take()))
}

/// Only files of this module are looked at: they are alone in their folder.
fn tidy(folder: &Path) {
    let mut files: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path()))).collect();
    files.sort();
    let extra = files.len().saturating_sub(FILES);
    for (_, path) in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

fn save(path: &Path, at: u64, value: &Value) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut temp, &json!({"at": at, "value": value}))?;
    temp.persist(path)?;
    tidy(folder);
    Ok(())
}

/// The data called `key`, at most `days` old; with 0 it is kept only while the extension runs,
/// for one hour. `again` fetches it anew. A copy that cannot be saved is no error.
pub async fn get<F>(ctx: &ExtensionContext, key: &str, days: u64, again: bool, fetch: F) -> Result<Arc<Value>, Fault>
where
    F: Future<Output = Result<Value, Fault>> + Send,
{
    let recent = |at: u64| if days == 0 { at <= now() && Duration::from_secs(now() - at) < Duration::from_secs(3600) } else { fresh(at, days) };
    if !again {
        if let Some(value) = memory(|kept| kept.get(key).filter(|(at, _)| recent(*at)).map(|(_, value)| value.clone())) {
            return Ok(value);
        }
    }
    let path = ctx.paths.data_dir.join("cache").join(format!("{key}.json"));
    if !again && days > 0 {
        let path = path.clone();
        if let Ok(Some((at, value))) = tokio::task::spawn_blocking(move || load(&path)).await {
            if fresh(at, days) {
                let value = Arc::new(value);
                remember(key, at, &value);
                return Ok(value);
            }
        }
    }
    let value = Arc::new(fetch.await?);
    let at = now();
    remember(key, at, &value);
    if days > 0 {
        let copy = value.clone();
        let _ = tokio::task::spawn_blocking(move || save(&path, at, &copy)).await;
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_expire_and_damage_is_ignored() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("cache").join("a.json");
        assert!(load(&path).is_none());
        save(&path, 7, &json!(["я"])).unwrap();
        assert_eq!(load(&path), Some((7, json!(["я"]))));
        std::fs::write(&path, "{\"at\":").unwrap();
        assert!(load(&path).is_none());
        assert!(fresh(now(), 1) && !fresh(now() - DAY, 1) && !fresh(now() + 100, 1) && !fresh(now(), 0));
    }

    #[test]
    fn old_files_make_room() {
        let folder = tempfile::tempdir().unwrap();
        for number in 0..FILES + 5 {
            std::fs::write(folder.path().join(number.to_string()), "x").unwrap();
        }
        tidy(folder.path());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), FILES);
    }
}
