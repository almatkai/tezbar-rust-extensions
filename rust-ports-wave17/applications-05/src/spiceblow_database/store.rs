//! What is remembered: the databases and the queued changes, which are private, and the saved
//! queries, the last used tables and the last searches, which are not.
use super::{address::Address, db::Statement};
use crate::{kit::{self, array, text, Fault}, secrets};
use serde_json::{json, Map, Value};
use tezbar_extension_sdk::{self as sdk, ExtensionContext};

const SECRETS: &str = "databases";
const MOST_QUEUED: usize = 500;

/// An object inside an object, made when it is missing or something else.
fn inner<'a>(value: &'a mut Value, name: &str) -> Result<&'a mut Map<String, Value>, String> {
    let entry = value.as_object_mut().ok_or("The saved data is damaged")?.entry(name).or_insert(json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    entry.as_object_mut().ok_or_else(|| "The saved data is damaged".into())
}

fn list<'a>(value: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>, String> {
    let entry = value.as_object_mut().ok_or("The saved data is damaged")?.entry(name).or_insert(json!([]));
    if !entry.is_array() {
        *entry = json!([]);
    }
    entry.as_array_mut().ok_or_else(|| "The saved data is damaged".into())
}

pub fn new_id() -> Result<String, String> {
    let mut raw = [0; 8];
    getrandom::fill(&mut raw).map_err(|_| "The system gave no random number")?;
    Ok(raw.iter().map(|byte| format!("{byte:02x}")).collect())
}

// --- Databases --------------------------------------------------------------------------------

/// Tells all screens which databases exist and which one is in use, without any address.
pub async fn share(ctx: &ExtensionContext, screen: &mut Value) -> Result<(), Fault> {
    let all = secrets::load(ctx, SECRETS).await?;
    let saved = array(&all["databases"]);
    let current = saved.iter().find(|one| one["id"] == all["current"]).or(saved.first());
    let kind = current.and_then(|one| Address::parse(text(one, "url")).ok()).map_or("postgres", |address| address.kind.word());
    let databases: Vec<Value> = saved
        .iter()
        .map(|one| {
            let shown = Address::parse(text(one, "url")).map_or_else(|_| "Damaged address".to_owned(), |address| address.shown());
            json!({"id": one["id"], "name": one["name"], "shown": shown})
        })
        .collect();
    let id = current.map_or("", |one| text(one, "id"));
    screen["shared"] = json!({
        "db": id,
        "name": current.map_or("", |one| text(one, "name")),
        "kind": kind,
        "databases": databases,
        "pending": array(&all["pending"][id]).len(),
    });
    Ok(())
}

pub async fn address_of(ctx: &ExtensionContext, id: &str) -> Result<Address, Fault> {
    let all = secrets::load(ctx, SECRETS).await?;
    let one = array(&all["databases"]).iter().find(|one| text(one, "id") == id);
    let one = one.ok_or_else(|| Fault::titled("Database Not Found", "This database is not saved any more. Go back and choose another one."))?;
    Ok(Address::parse(text(one, "url"))?)
}

/// The address of the database in use.
pub async fn address(ctx: &ExtensionContext, screen: &Value) -> Result<Address, Fault> {
    address_of(ctx, text(&screen["shared"], "db")).await
}

/// Saves a database and starts using it. `id` is empty for a new one. An address that is saved
/// already only gets the new name. Says whether queued changes were dropped, because they were
/// made for another database.
pub async fn save_database(ctx: &ExtensionContext, id: String, name: String, address: Address) -> Result<bool, String> {
    let fresh = new_id()?;
    secrets::update(ctx, SECRETS, move |all| {
        let saved = list(all, "databases")?;
        let own = saved.iter().position(|one| !id.is_empty() && text(one, "id") == id);
        let same = saved.iter().position(|one| text(one, "url") == address.raw);
        let (at, id) = match (own, same) {
            (Some(own), Some(same)) if own != same => {
                return Err(format!("This address is already saved as “{}”.", text(&saved[same], "name")));
            }
            (Some(at), _) | (None, Some(at)) => (at, text(&saved[at], "id").to_owned()),
            _ => {
                saved.push(json!({}));
                (saved.len() - 1, fresh)
            }
        };
        let moved = Address::parse(text(&saved[at], "url")).is_ok_and(|old| old.shown() != address.shown());
        saved[at] = json!({"id": id, "name": name, "url": address.raw});
        let dropped = moved && inner(all, "pending")?.remove(&id).is_some();
        all["current"] = json!(id);
        Ok(dropped)
    })
    .await
}

pub async fn choose_database(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    secrets::update(ctx, SECRETS, move |all| {
        all["current"] = json!(id);
        Ok(())
    })
    .await
}

/// Forgets a database with everything that belongs to it.
pub async fn delete_database(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    let gone = id.clone();
    secrets::update(ctx, SECRETS, move |all| {
        list(all, "databases")?.retain(|one| text(one, "id") != gone);
        inner(all, "pending")?.remove(&gone);
        Ok(())
    })
    .await?;
    let gone = id.clone();
    sdk::update_store(ctx, "queries", move |all| {
        list(all, "list")?.retain(|one| text(one, "db") != gone);
        Ok(())
    })
    .await?;
    let gone = id.clone();
    sdk::update_store(ctx, "order", move |all| {
        inner(all, "databases")?.remove(&gone);
        Ok(())
    })
    .await?;
    sdk::update_store(ctx, "search", move |all| {
        inner(all, "texts")?.retain(|key, _| !key.starts_with(&format!("{id}/")));
        Ok(())
    })
    .await?;
    Ok(())
}

// --- Queued changes ---------------------------------------------------------------------------

pub async fn queued(ctx: &ExtensionContext, screen: &Value) -> Result<Vec<Statement>, Fault> {
    let all = secrets::load(ctx, SECRETS).await?;
    let mine = all["pending"][text(&screen["shared"], "db")].clone();
    if mine.is_null() {
        return Ok(vec![]);
    }
    serde_json::from_value(mine).map_err(|_| Fault::titled("Transaction Damaged", "The queued changes cannot be read. Empty the transaction state."))
}

/// Queues changes and says how many wait now.
pub async fn queue(ctx: &ExtensionContext, screen: &Value, more: &Value) -> Result<usize, String> {
    let (id, more) = (text(&screen["shared"], "db").to_owned(), array(more).to_vec());
    secrets::update(ctx, SECRETS, move |all| {
        let pending = inner(all, "pending")?.entry(id).or_insert(json!([]));
        let pending = pending.as_array_mut().ok_or("The queued changes are damaged. Empty the transaction state.")?;
        if pending.len() + more.len() > MOST_QUEUED {
            return Err(format!("A transaction takes at most {MOST_QUEUED} statements. Run or empty it first."));
        }
        pending.extend(more);
        Ok(pending.len())
    })
    .await
}

pub async fn clear_queue(ctx: &ExtensionContext, screen: &Value) -> Result<(), String> {
    let id = text(&screen["shared"], "db").to_owned();
    secrets::update(ctx, SECRETS, move |all| {
        inner(all, "pending")?.remove(&id);
        Ok(())
    })
    .await
}

// --- Queries and habits -----------------------------------------------------------------------

pub async fn queries(ctx: &ExtensionContext, screen: &Value) -> Result<Vec<Value>, Fault> {
    let all = sdk::read_store(ctx, "queries").await?;
    Ok(array(&all["list"]).iter().filter(|one| one["db"] == screen["shared"]["db"]).cloned().collect())
}

pub async fn query(ctx: &ExtensionContext, screen: &Value, id: &str) -> Result<Value, Fault> {
    let found = queries(ctx, screen).await?.into_iter().find(|one| text(one, "id") == id);
    found.ok_or_else(|| Fault::titled("Query Not Found", "This query is not saved any more. Go back to the list."))
}

pub async fn save_query(ctx: &ExtensionContext, query: Value) -> Result<(), String> {
    sdk::update_store(ctx, "queries", move |all| {
        let saved = list(all, "list")?;
        match saved.iter().position(|one| one["id"] == query["id"]) {
            Some(at) => saved[at] = query,
            None => saved.push(query),
        }
        Ok(())
    })
    .await
    .map(|_| ())
}

pub async fn delete_query(ctx: &ExtensionContext, id: String) -> Result<(), String> {
    sdk::update_store(ctx, "queries", move |all| {
        list(all, "list")?.retain(|one| text(one, "id") != id);
        Ok(())
    })
    .await
    .map(|_| ())
}

/// The tables and queries of a database, last used first.
pub async fn order(ctx: &ExtensionContext, screen: &Value) -> Vec<String> {
    let all = kit::recall(ctx, "order").await;
    kit::strings(&all["databases"][text(&screen["shared"], "db")])
}

pub async fn used(ctx: &ExtensionContext, screen: &Value, id: &str) -> Result<(), String> {
    let (db, id) = (text(&screen["shared"], "db").to_owned(), json!(id));
    sdk::update_store(ctx, "order", move |all| {
        let entry = inner(all, "databases")?.entry(db).or_insert(json!([]));
        let before: Vec<Value> = array(entry).iter().filter(|one| **one != id).take(199).cloned().collect();
        *entry = std::iter::once(id).chain(before).collect();
        Ok(())
    })
    .await
    .map(|_| ())
}

fn place(screen: &Value) -> String {
    format!("{}/{}", text(&screen["shared"], "db"), text(screen, "source"))
}

/// The text and the field of the last search in this table or query.
pub async fn last_search(ctx: &ExtensionContext, screen: &Value) -> Value {
    let all = kit::recall(ctx, "search").await;
    all["texts"][place(screen)].clone()
}

pub async fn remember_search(ctx: &ExtensionContext, screen: &Value) -> Result<(), String> {
    let (place, value) = (place(screen), json!({"text": text(screen, "query"), "field": text(screen, "field")}));
    sdk::update_store(ctx, "search", move |all| {
        let texts = inner(all, "texts")?;
        if texts.len() > 300 {
            texts.clear();
        }
        texts.insert(place, value);
        Ok(())
    })
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_parts_are_replaced_not_indexed() {
        let mut all = json!({"pending": 5, "databases": "x"});
        inner(&mut all, "pending").unwrap().insert("a".into(), json!(1));
        list(&mut all, "databases").unwrap().push(json!(2));
        assert_eq!(all, json!({"pending": {"a": 1}, "databases": [2]}));
        assert!(inner(&mut json!([]), "a").is_err() && list(&mut json!(null), "a").is_err());
        assert_eq!(new_id().unwrap().len(), 16);
    }
}
