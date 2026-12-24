use crate::{node, section, transfer, View};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{cmp::Reverse, sync::OnceLock};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};

const STORE: &str = "git-commands";
const SOURCE: &str = include_str!("../git-commands/upstream/src/alias.json");

#[derive(Deserialize)]
struct Alias {
    name: String,
    command: String,
    description: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct History {
    pinned: Vec<String>,
    recent: Vec<String>,
    show_details: bool,
}

fn catalog() -> &'static [Alias] {
    static ENTRIES: OnceLock<Vec<Alias>> = OnceLock::new();
    ENTRIES.get_or_init(|| serde_json::from_str(SOURCE).expect("bundled Git commands are valid"))
}

fn score(entry: &Alias, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    let name = entry.name.to_lowercase();
    let command = entry.command.to_lowercase();
    let description = entry.description.to_lowercase();
    let mut score = 10u32.saturating_sub(name.len() as u32);
    if command == query || command.strip_prefix("git ") == Some(query) {
        score += 50;
    }
    for term in query.split_whitespace() {
        let keyword = entry
            .keywords
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(term));
        if !keyword
            && !name.contains(term)
            && !command.contains(term)
            && !description.contains(term)
        {
            return None;
        }
        score += 60 * u32::from(name == term);
        score += 25 * u32::from(name.starts_with(term));
        score += 40
            * u32::from(
                command
                    .strip_prefix("git ")
                    .is_some_and(|rest| rest.starts_with(term)),
            );
        score += 10 * u32::from(command.contains(term));
        score += 20 * u32::from(keyword);
        score += 5 * u32::from(description.contains(term));
    }
    Some(score)
}

fn limit(prefs: &Value, key: &str) -> usize {
    prefs[key]
        .as_str()
        .and_then(|s| s.parse::<usize>().ok())
        .or_else(|| prefs[key].as_u64().and_then(|n| n.try_into().ok()))
        .unwrap_or(3)
        .min(7)
}

fn row(view: &mut View, entry: &Alias, history: &History, prefs: &Value, group: &str) -> Value {
    let pinned = history.pinned.contains(&entry.name);
    let value = entry.name.as_str();
    let mut actions = vec![
        view.action("Copy Alias", "Action.CopyToClipboard", "copy-alias", value),
        view.action("Paste Alias", "Action.Paste", "paste-alias", value),
        view.action(
            "Copy Command",
            "Action.CopyToClipboard",
            "copy-command",
            value,
        ),
        view.action("Paste Command", "Action.Paste", "paste-command", value),
        view.action(
            if pinned { "Unpin" } else { "Pin" },
            "Action",
            if pinned { "unpin" } else { "pin" },
            value,
        ),
        view.action("Toggle Details", "Action", "toggle-details", Value::Null),
    ];
    if !history.recent.is_empty() {
        actions.push(view.action("Clear All Recent", "Action", "clear-recent", Value::Null));
    }
    let mut props = json!({
        "id":format!("{group}:{value}"),"title":value,"subtitle":entry.command,"actionIds":actions
    });
    if prefs["ShowTypeIcon"].as_bool().unwrap_or(true) {
        let color = match entry.kind.as_str() {
            "show" => "Green",
            "delete" => "Red",
            _ => "#2978C9",
        };
        props["icon"] = json!({"source":"●","tintColor":color});
    }
    if pinned && group != "pinned" {
        let color = if prefs["IconPinColored"].as_bool().unwrap_or(true) {
            "Yellow"
        } else {
            "secondaryText"
        };
        props["accessories"] = json!([{"text":"Pinned"}]);
        props["icon"] = json!({"source":"◆","tintColor":color});
    }
    let detail = node(
        "List.Item.Detail",
        json!({"markdown":format!(
            "## {value}\n\n```\n{}\n```\n\n{}", entry.command, entry.description
        )}),
        vec![],
    );
    node("List.Item", props, vec![detail])
}

fn render(state: &mut Value, history: &History) -> Value {
    let query = state["query"].as_str().unwrap_or("").trim().to_lowercase();
    let prefs = &state["preferences"];
    let mut matching: Vec<_> = catalog()
        .iter()
        .filter_map(|entry| score(entry, &query).map(|rank| (entry, rank)))
        .collect();
    if !query.is_empty() {
        matching.sort_by_key(|(entry, rank)| (Reverse(*rank), &entry.name));
    }
    let mut view = View::default();
    let mut children = Vec::new();
    for (key, title, entries, max) in [
        ("pinned", "Pinned", &history.pinned, limit(prefs, "MaxPins")),
        (
            "recent",
            "Recent",
            &history.recent,
            limit(prefs, "MaxRecent"),
        ),
    ] {
        let rows: Vec<_> = entries
            .iter()
            .filter_map(|name| matching.iter().find(|(entry, _)| &entry.name == name))
            .take(max)
            .map(|(entry, _)| row(&mut view, entry, history, prefs, key))
            .collect();
        if !rows.is_empty() {
            children.push(section(title, rows));
        }
    }
    if matching.is_empty() {
        children.push(node(
            "List.EmptyView",
            json!({"title":"No matching Git commands"}),
            vec![],
        ));
    } else {
        children.push(section(
            "All aliases",
            matching
                .into_iter()
                .map(|(entry, _)| row(&mut view, entry, history, prefs, "all"))
                .collect(),
        ));
    }
    let root = node(
        "List",
        json!({
            "filtering":false,"__hasServerSearch":true,"searchText":state["query"],
            "searchBarPlaceholder":"Search command, description or alias","isShowingDetail":history.show_details
        }),
        children,
    );
    view.finish("Git Commands", root, state)
}

pub async fn handle(ctx: &ExtensionContext, state: &mut Value, route: &Value) -> CoreResult {
    let verb = route["verb"].as_str().unwrap_or("");
    let name = route["value"].as_str().unwrap_or("").to_owned();
    if verb.starts_with("copy-") || verb.starts_with("paste-") {
        let entry = catalog()
            .iter()
            .find(|entry| entry.name == name)
            .ok_or("Alias not found")?;
        let text = if verb.ends_with("-alias") {
            &entry.name
        } else {
            &entry.command
        };
        transfer(ctx, text, verb.starts_with("paste-")).await?;
    }
    let stored = if route.is_null() {
        sdk::read_store(ctx, STORE).await?
    } else {
        let verb = verb.to_owned();
        sdk::update_store(ctx, STORE, move |store| {
            let mut history: History =
                serde_json::from_value(store.clone()).map_err(|e| e.to_string())?;
            match verb.as_str() {
                "pin" => {
                    if !history.pinned.contains(&name) {
                        history.pinned.insert(0, name.clone());
                    }
                    history.recent.retain(|entry| entry != &name);
                }
                "unpin" => history.pinned.retain(|entry| entry != &name),
                "toggle-details" => history.show_details = !history.show_details,
                "clear-recent" => history.recent.clear(),
                "copy-alias" | "copy-command" | "paste-alias" | "paste-command" => {
                    if !history.pinned.contains(&name) {
                        history.recent.retain(|entry| entry != &name);
                        history.recent.insert(0, name);
                        history.recent.truncate(catalog().len());
                    }
                }
                _ => return Err("Unknown action".into()),
            }
            *store = serde_json::to_value(history).map_err(|e| e.to_string())?;
            Ok(())
        })
        .await?
    };
    let history = serde_json::from_value(stored).map_err(|e| e.to_string())?;
    Ok(render(state, &history))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_every_pinned_entry_and_ranks_base_aliases() {
        assert_eq!(catalog().len(), 234);
        let entries: std::collections::HashSet<_> =
            catalog().iter().map(|item| &item.name).collect();
        assert_eq!(entries.len(), 234);
        assert!(catalog()
            .iter()
            .all(|item| !item.command.contains(['\r', '\n', '\0'])));
        let mut state = json!({"query":"status"});
        let view = render(&mut state, &History::default());
        let first = &view["root"]["children"][0]["children"][0]["props"];
        assert_eq!(first["subtitle"], "git status");
        assert_eq!(view["root"]["props"]["__hasServerSearch"], true);
    }
}
