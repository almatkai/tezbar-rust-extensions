//! The last searches, kept on this computer for each server.
use super::{
    client::{Fault, Source},
    Step,
};
use crate::kit::{self, Panel};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "history";
const MOST: usize = 50;

/// Puts a search on top. If the last one was only a part of it, still being typed, it gives way.
fn add(entries: &mut Vec<Value>, query: &str, pattern: &str, now: i64) {
    let last = entries.first().map(|entry| ui::text(entry, "query").to_owned());
    if last.is_some_and(|last| query.starts_with(&last) || query.ends_with(&last)) {
        entries.remove(0);
    }
    entries.insert(0, json!({"query": query, "pattern": pattern, "timestamp": now}));
    entries.truncate(MOST);
}

async fn change(ctx: &ExtensionContext, source: &Source, edit: impl FnOnce(&mut Vec<Value>) + Send + 'static) -> Result<(), String> {
    let server = source.instance.clone();
    let work = sdk::update_store(ctx, STORE, move |store| {
        let mut entries = kit::list(&store[server.as_str()]).to_vec();
        edit(&mut entries);
        store[server.as_str()] = json!(entries);
        Ok(())
    });
    work.await.map(|_| ())
}

pub async fn remember(ctx: &ExtensionContext, source: &Source, query: &str, pattern: &str) -> Result<(), String> {
    let (query, pattern) = (query.trim().to_owned(), pattern.to_owned());
    change(ctx, source, move |entries| add(entries, &query, &pattern, kit::now_ms())).await
}

/// Opens another command of this extension.
pub async fn launch(ctx: &ExtensionContext, command: &str, context: Value) -> CoreResult {
    let reply = ctx.host("host.window.launchCommand", json!({"commandName": command, "launchContext": context})).await?;
    ui::checked(reply, "Tezbar could not open the command")?;
    Ok(sdk::unchanged())
}

async fn show(ctx: &ExtensionContext, source: &Source, state: &mut Value) -> Result<Value, Fault> {
    let store = sdk::read_store(ctx, STORE).await?;
    let mut view = View::default();
    let new = view.act("New Search", "new", Value::Null);
    let mut rows = vec![];
    for (index, entry) in kit::list(&store[source.instance.as_str()]).iter().enumerate() {
        let (query, pattern) = (ui::text(entry, "query"), ui::text(entry, "pattern"));
        let same = json!({"query": query, "pattern": pattern, "timestamp": entry["timestamp"]});
        let page = super::search::address(source, query, pattern);
        let ids = vec![
            view.act("Search Again", "again", same.clone()),
            view.act("Open Query in Browser", "open", page),
            view.act("Copy Query", "copy", query),
            view.danger("Remove from History", "remove", same),
            view.danger("Clear History", "clear", Value::Null),
            new.clone(),
        ];
        let at = entry["timestamp"].as_i64().unwrap_or(0);
        rows.push(ui::list_item(&format!("search-{index}"), &kit::clip(&ui::clean_line(query, 2000), 300), pattern, Some(&kit::ago(at, kit::now_ms())), ids));
    }
    if rows.is_empty() {
        rows.push(ui::empty("List.EmptyView", "No searches yet", "Your code searches appear here.", &[new]));
    }
    let title = format!("Searches on {}", source.name());
    let root = ui::node("List", json!({"searchBarPlaceholder": "Filter searches"}), rows);
    Ok(view.finish(state, &title, root))
}

pub async fn handle(ctx: &ExtensionContext, source: &Source, step: &Step<'_>, state: &mut Value) -> Result<Value, Fault> {
    let search = if source.is_public() && step.command.ends_with("DotCom") { "searchDotCom" } else { "searchInstance" };
    let mut notice = "";
    match step.verb {
        "new" => return Ok(launch(ctx, search, json!({})).await?),
        "again" => return Ok(launch(ctx, search, json!({"search": step.data})).await?),
        "remove" => {
            let gone = step.data.clone();
            change(ctx, source, move |entries| {
                if let Some(at) = entries.iter().position(|entry| entry["query"] == gone["query"] && entry["timestamp"] == gone["timestamp"]) {
                    entries.remove(at);
                }
            })
            .await?;
            notice = "Search removed";
        }
        "clear" => {
            let body = format!("All saved searches on {} are removed from this computer.", source.name());
            if !kit::confirm(ctx, "Clear the search history?", &body, "Clear History").await? {
                return Ok(sdk::unchanged());
            }
            change(ctx, source, Vec::clear).await?;
            notice = "Search history cleared";
        }
        "start" | "refresh" => {}
        _ => return Ok(sdk::unchanged()),
    }
    let reply = show(ctx, source, state).await?;
    Ok(if notice.is_empty() { reply } else { kit::with_notice(reply, notice, true) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_growing_query_is_one_search() {
        let mut entries = vec![];
        for query in ["при", "привет", "repo:a привет", "other"] {
            add(&mut entries, query, "keyword", 1);
        }
        assert_eq!(entries.iter().map(|e| ui::text(e, "query")).collect::<Vec<_>>(), ["other", "repo:a привет"]);
        for n in 0..80 {
            add(&mut entries, &format!("q{n}-"), "standard", n);
        }
        assert_eq!((entries.len(), ui::text(&entries[0], "query")), (MOST, "q79-"));
    }
}
