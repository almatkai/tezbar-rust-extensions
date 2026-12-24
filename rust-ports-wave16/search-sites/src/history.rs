//! Earlier searches, newest first, in one private file per kind.
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};
use tezbar_port_kit::ui;

const MOST: usize = 200;

/// Puts `entry` on top and drops an older one with the same query.
pub fn put(items: &mut Vec<Value>, entry: Value) {
    items.retain(|item| item["query"] != entry["query"]);
    items.insert(0, entry);
    items.truncate(MOST);
}

pub fn remove(items: &mut Vec<Value>, query: &str) {
    items.retain(|item| item["query"] != query);
}

/// The items in a store or in the state. Anything that is not an entry is left out.
pub fn read(store: &Value) -> Vec<Value> {
    let items = store["items"].as_array().cloned().unwrap_or_default();
    items.into_iter().filter(|item| !ui::text(item, "query").is_empty()).take(MOST).collect()
}

/// An unreadable file counts as an empty history.
pub async fn load(ctx: &ExtensionContext, name: &str) -> Vec<Value> {
    read(&sdk::read_store(ctx, name).await.unwrap_or_default())
}

/// Changes the stored history and returns the new one.
pub async fn change<F>(ctx: &ExtensionContext, name: &str, change: F) -> Result<Vec<Value>, String>
where
    F: FnOnce(&mut Vec<Value>) + Send + 'static,
{
    let store = sdk::update_store(ctx, name, move |store| {
        let mut items = read(store);
        change(&mut items);
        store["items"] = json!(items);
        Ok(())
    });
    store.await.map(|store| read(&store)).map_err(|_| "The search history could not be saved".into())
}

pub async fn clear(ctx: &ExtensionContext, name: &str) -> Result<(), String> {
    match tokio::fs::remove_file(ctx.paths.data_dir.join(name).join("storage.json")).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err("The search history could not be cleared".into())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_search_moves_to_the_top() {
        let mut items = vec![];
        for query in ["a", "б", "a"] {
            put(&mut items, json!({"query": query}));
        }
        assert_eq!(items, [json!({"query": "a"}), json!({"query": "б"})]);
        remove(&mut items, "a");
        assert_eq!(items.len(), 1);
        for n in 0..500 {
            put(&mut items, json!({"query": n.to_string()}));
        }
        assert_eq!((items.len(), &items[0]["query"]), (MOST, &json!("499")));
    }

    #[test]
    fn odd_entries_are_left_out() {
        assert_eq!(read(&json!({"items": [1, {}, {"query": ""}, {"query": "x"}]})).len(), 1);
        assert!(read(&json!({"items": "x"})).is_empty() && read(&Value::Null).is_empty());
    }
}
