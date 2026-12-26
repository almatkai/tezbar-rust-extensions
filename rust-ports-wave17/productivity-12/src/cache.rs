//! Answers that can be fetched again, one JSON file per name in the extension's folder. A file that
//! is missing or damaged counts as empty, and trouble while writing costs only a later request.
//! Nothing the user entered belongs here.
use serde_json::Value;
use std::io::Write;
use tezbar_extension_sdk::ExtensionContext;

const LIMIT: u64 = 32 * 1024 * 1024;

pub async fn load(ctx: &ExtensionContext, name: &str) -> Value {
    let path = ctx.paths.data_dir.join(format!("cache-{name}.json"));
    let read = move || {
        let small = std::fs::metadata(&path).is_ok_and(|file| file.len() <= LIMIT);
        small.then(|| std::fs::read(&path).ok()).flatten().and_then(|bytes| serde_json::from_slice(&bytes).ok())
    };
    let saved: Option<Value> = tokio::task::spawn_blocking(read).await.ok().flatten();
    saved.filter(Value::is_object).unwrap_or_else(|| Value::Object(Default::default()))
}

pub async fn save(ctx: &ExtensionContext, name: &str, value: &Value) {
    let (folder, file) = (ctx.paths.data_dir.clone(), format!("cache-{name}.json"));
    let Ok(bytes) = serde_json::to_vec(value) else { return };
    let write = move || -> std::io::Result<()> {
        std::fs::create_dir_all(&folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
        temp.write_all(&bytes)?;
        temp.persist(folder.join(file))?;
        Ok(())
    };
    let _ = tokio::task::spawn_blocking(write).await;
}
