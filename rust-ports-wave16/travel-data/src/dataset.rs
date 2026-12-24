//! A public list that is downloaded once in a while and searched on this computer.
use crate::shared::{self, list, Problem};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::web;
use tokio::sync::Mutex;

const DAY: i64 = 24 * 60 * 60 * 1000;

pub struct Source {
    /// Also the name of the file that keeps the list.
    pub name: &'static str,
    pub url: &'static str,
    pub days: i64,
    /// The part of the download that is needed, or `None` when it is something else.
    pub reduce: fn(&Value) -> Option<Vec<Value>>,
}

#[derive(Clone)]
pub struct Loaded {
    pub rows: Arc<Vec<Value>>,
    /// Why an older copy is shown instead of a new one.
    pub old: Option<String>,
}

/// When a list was downloaded, and its rows.
type Kept = (i64, Arc<Vec<Value>>);

static MEMORY: Mutex<Option<HashMap<&'static str, Kept>>> = Mutex::const_new(None);

async fn download(source: &Source) -> Result<Vec<Value>, Problem> {
    let reply = web::Request::get(source.url).limit(12 * 1024 * 1024).timeout(30).send().await?;
    let data = shared::answer(reply, "")?;
    (source.reduce)(&data).filter(|rows| !rows.is_empty()).ok_or_else(|| "The downloaded list has an unknown form".into())
}

/// The list. `fresh` downloads it again even when the copy is recent.
pub async fn load(ctx: &ExtensionContext, source: &Source, fresh: bool) -> Result<Loaded, Problem> {
    let mut memory = MEMORY.lock().await;
    let memory = memory.get_or_insert_with(HashMap::new);
    if !memory.contains_key(source.name) {
        // A damaged copy is only a reason to download a new one.
        let store = sdk::read_store(ctx, source.name).await.unwrap_or_default();
        let rows = list(&store["rows"]);
        if !rows.is_empty() {
            memory.insert(source.name, (store["at"].as_i64().unwrap_or(0), Arc::new(rows.to_vec())));
        }
    }
    let kept = memory.get(source.name).cloned();
    if let Some((at, rows)) = &kept {
        if !fresh && (0..source.days * DAY).contains(&(shared::now() - at)) {
            return Ok(Loaded { rows: rows.clone(), old: None });
        }
    }
    match (download(source).await, kept) {
        (Ok(rows), _) => {
            let (at, rows) = (shared::now(), Arc::new(rows));
            memory.insert(source.name, (at, rows.clone()));
            let store = json!({"at": at, "rows": *rows});
            // Without the copy on disk the list is just downloaded again next time.
            let _ = tokio::fs::remove_file(ctx.paths.data_dir.join(source.name).join("storage.json")).await;
            let _ = sdk::update_store(ctx, source.name, move |kept| {
                *kept = store;
                Ok(())
            })
            .await;
            Ok(Loaded { rows, old: None })
        }
        (Err(problem), Some((_, rows))) => Ok(Loaded { rows, old: Some(format!("Showing the saved list. {}", problem.text)) }),
        (Err(problem), None) => Err(problem),
    }
}