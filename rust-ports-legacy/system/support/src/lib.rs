use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};
use tezbar_extension_sdk::{CoreResult, Extension};

mod tray;
pub use tray::Tray;

pub fn serve(extension: impl Extension + 'static) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("extension runtime");
    if let Err(error) = runtime.block_on(tezbar_visible_replies::serve(extension)) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

pub fn item(id: &str, title: &str, subtitle: &str, actions: &[&str]) -> Value {
    json!({
        "type":"List.Item",
        "props":{"id":id,"title":title,"subtitle":subtitle,"actionIds":actions},
        "children":[]
    })
}

pub fn action(id: &str, title: &str) -> Value {
    json!({"id":id,"title":title,"kind":"callback"})
}

pub fn list(title: &str, rows: Vec<Value>, actions: Vec<Value>, refresh: Option<u64>) -> Value {
    let mut result = tezbar_extension_sdk::view(
        title,
        json!({"type":"List","props":{},"children":rows}),
        actions,
    );
    if let Some(ms) = refresh {
        result["refreshMs"] = json!(ms);
    }
    result
}

pub fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file).map_err(|e| format!("Invalid saved state: {e}")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn save<T: Serialize>(path: &Path, state: &T) -> Result<(), String> {
    let dir = path.parent().ok_or("Missing data directory")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut temporary, state).map_err(|e| e.to_string())?;
    temporary.flush().map_err(|e| e.to_string())?;
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    temporary.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn unsupported(operation: &str) -> CoreResult {
    Err(format!("Unsupported operation: {operation}"))
}
