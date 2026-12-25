//! What was opened lately, kept on this computer.
use crate::kit::{self, array, text};
use serde_json::{json, Value};
use tezbar_extension_sdk::ExtensionContext;

const STORE: &str = "recent";
/// What was found last in the repositories that were opened.
const FOUND: &str = "contexts";
const KEPT: usize = 10;
const KEPT_REPOSITORIES: usize = 25;

fn same(kind: &str, one: &Value, other: &Value) -> bool {
    let keys: &[&str] = if kind == "branches" { &["name", "repo"] } else { &["id"] };
    keys.iter().all(|key| one[*key] == other[*key])
}

fn without(store: &Value, kind: &str, item: &Value) -> Vec<Value> {
    array(&store[kind]).iter().filter(|one| !same(kind, one, item)).cloned().collect()
}

fn object(store: &mut Value) -> &mut Value {
    if !store.is_object() {
        *store = json!({});
    }
    store
}

pub async fn all(ctx: &ExtensionContext) -> Value {
    let store = kit::recall(ctx, STORE).await;
    if store.is_object() { store } else { json!({}) }
}

/// Puts an item first and returns all lists.
pub async fn visit(ctx: &ExtensionContext, kind: &str, mut item: Value) -> Result<Value, String> {
    if let Some(item) = item.as_object_mut() {
        // The text is only needed for a preview, which recent items do not have.
        item.remove("body");
    }
    let kind = kind.to_owned();
    kit::change(ctx, STORE, move |store| {
        let store = object(store);
        let mut list = without(store, &kind, &item);
        list.insert(0, item);
        list.truncate(if kind == "repositories" { KEPT_REPOSITORIES } else { KEPT });
        store[&kind] = json!(list);
        Ok(store.clone())
    })
    .await
}

pub async fn forget(ctx: &ExtensionContext, kind: &str, item: Value) -> Result<Value, String> {
    if kind == "repositories" {
        let full = text(&item, "full").to_owned();
        kit::change(ctx, FOUND, move |store| {
            let store = object(store);
            store["list"] = array(&store["list"]).iter().filter(|one| one["repo"] != full.as_str()).cloned().collect();
            Ok(())
        })
        .await?;
    }
    let kind = kind.to_owned();
    kit::change(ctx, STORE, move |store| {
        let store = object(store);
        store[&kind] = json!(without(store, &kind, &item));
        Ok(store.clone())
    })
    .await
}

/// What was found in a repository the last time, or null.
pub async fn found(ctx: &ExtensionContext, repository: &str) -> Value {
    let store = kit::recall(ctx, FOUND).await;
    array(&store["list"]).iter().find(|one| one["repo"] == repository).map(|one| one["found"].clone()).unwrap_or_default()
}

pub async fn keep_found(ctx: &ExtensionContext, repository: &str, found: Value) -> Result<(), String> {
    let repository = repository.to_owned();
    kit::change(ctx, FOUND, move |store| {
        let store = object(store);
        let rest = array(&store["list"]).iter().filter(|one| one["repo"] != repository.as_str()).take(KEPT - 1).cloned();
        store["list"] = std::iter::once(json!({"repo": repository, "found": found})).chain(rest).collect();
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_is_known_by_name_and_repository() {
        let store = json!({"branches": [{"name": "main", "repo": "a/b"}, {"name": "main", "repo": "a/c"}], "issues": [{"id": "1"}]});
        assert_eq!(without(&store, "branches", &json!({"name": "main", "repo": "a/b"})), [json!({"name": "main", "repo": "a/c"})]);
        assert!(without(&store, "issues", &json!({"id": "1"})).is_empty() && without(&json!(5), "pulls", &json!({})).is_empty());
    }
}
