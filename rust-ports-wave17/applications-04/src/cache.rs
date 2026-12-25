//! Public data that hardly ever changes, kept in the extension's own folder.
use crate::kit::Fault;
use serde_json::{json, Value};
use std::{future::Future, path::Path, time::SystemTime};
use tezbar_extension_sdk::ExtensionContext;

const DAY: u64 = 86_400;

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// The saved value, if it is young enough. A clock that was set back does not keep it for ever.
fn load(path: &Path, days: u64) -> Option<Value> {
    let mut saved: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let age = now().checked_sub(saved["at"].as_u64()?)?;
    if age >= days.saturating_mul(DAY) {
        return None;
    }
    saved.get_mut("value").map(Value::take)
}

fn save(path: &Path, value: &Value) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut temp, &json!({"at": now(), "value": value}))?;
    temp.persist(path)?;
    Ok(())
}

/// The data called `key`, at most `days` old. A copy that cannot be saved is no error.
pub async fn get<F>(ctx: &ExtensionContext, key: &str, days: u64, fetch: F) -> Result<Value, Fault>
where
    F: Future<Output = Result<Value, Fault>> + Send,
{
    let path = ctx.paths.data_dir.join("cache").join(format!("{key}.json"));
    let file = path.clone();
    if let Ok(Some(value)) = tokio::task::spawn_blocking(move || load(&file, days)).await {
        return Ok(value);
    }
    let value = fetch.await?;
    let copy = value.clone();
    let _ = tokio::task::spawn_blocking(move || save(&path, &copy)).await;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_expire_and_damage_is_ignored() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("cache").join("a.json");
        assert!(load(&path, 1).is_none());
        save(&path, &json!(["я"])).unwrap();
        assert_eq!(load(&path, 1), Some(json!(["я"])));
        assert!(load(&path, 0).is_none());
        std::fs::write(&path, json!({"at": now() + 1000, "value": 1}).to_string()).unwrap();
        assert!(load(&path, 1).is_none());
        std::fs::write(&path, "{\"at\":").unwrap();
        assert!(load(&path, 1).is_none());
    }
}
