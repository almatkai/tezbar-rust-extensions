//! Bash Commands: a searchable cheat sheet with pinned and recent commands. The sheet itself is
//! read from its public home and kept for a week.
use crate::shared;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::{ui::{self, View}, web};

const SHEET: &str = "https://raw.githubusercontent.com/raycast/extensions/main/extensions/bash-commands/src/data/bash-commands.json";
const FRESH: i64 = 7 * 24 * 3600;
const RECENT: usize = 5;
const MOST: usize = 2000;

struct Entry {
    /// The name, with a number if an earlier command has the same one.
    key: String,
    name: String,
    command: String,
    kind: String,
    description: String,
    notes: String,
}

fn entries(sheet: &Value) -> Vec<Entry> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let read = |row: &Value| {
        let name = ui::clean_line(ui::text(row, "name"), 200);
        let command = ui::bounded(ui::text(row, "command"), 2000);
        if name.is_empty() || command.trim().is_empty() {
            return None;
        }
        let count = seen.entry(name.clone()).or_default();
        *count += 1;
        Some(Entry {
            key: if *count == 1 { name.clone() } else { format!("{name} ({count})") },
            name,
            command,
            kind: ui::clean_line(ui::text(row, "type"), 60),
            description: ui::clean_line(ui::text(row, "description"), 500),
            notes: ui::bounded(ui::text(row, "notes"), 4000),
        })
    };
    sheet.as_array().into_iter().flatten().take(MOST).filter_map(read).collect()
}

/// The sheet from the store, or from the network if that copy is old or `force` is set.
async fn load(ctx: &ExtensionContext, force: bool) -> Result<Vec<Entry>, String> {
    let store = sdk::read_store(ctx, "sheet").await.unwrap_or_default();
    let known = entries(&store["rows"]);
    let now = chrono::Utc::now().timestamp();
    let age = now - store["at"].as_i64().unwrap_or(0);
    if !force && !known.is_empty() && (0..FRESH).contains(&age) {
        return Ok(known);
    }
    let sheet = match web::Request::get(SHEET).json().await {
        Ok(sheet) if !entries(&sheet).is_empty() => sheet,
        // An old copy is better than none.
        _ if !force && !known.is_empty() => return Ok(known),
        Ok(_) => return Err("The command list has changed and could not be read".into()),
        Err(error) => return Err(error),
    };
    let found = entries(&sheet);
    let saved = sdk::update_store(ctx, "sheet", move |store| {
        *store = json!({"rows": sheet, "at": now});
        Ok(())
    });
    // Without the copy the next start reads the list again.
    let _ = saved.await;
    Ok(found)
}

fn keys(choices: &Value, field: &str) -> Vec<String> {
    choices[field].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Notes are Markdown from outside: code stays code, everything else becomes plain text.
fn notes(text: &str) -> String {
    let (mut out, mut code) = (vec![], None::<Vec<&str>>);
    for line in text.lines() {
        match (&mut code, line.trim_start().starts_with("```")) {
            (Some(lines), true) => {
                out.push(shared::fence(&lines.join("\n"), "bash"));
                code = None;
            }
            (Some(lines), false) => lines.push(line),
            (None, true) => code = Some(vec![]),
            (None, false) => {
                let spans = line.split('`').enumerate();
                let span = |(at, part): (usize, &str)| if at % 2 == 1 && !part.is_empty() { format!("`{part}`") } else { ui::escape_markdown(part) };
                out.push(spans.map(span).collect());
            }
        }
    }
    if let Some(lines) = code {
        out.push(shared::fence(&lines.join("\n"), "bash"));
    }
    out.join("\n")
}

fn title_case(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn detail(entry: &Entry) -> Value {
    let mut markdown = format!("{}\n\n{}", shared::fence(&entry.command, "bash"), ui::escape_markdown(&entry.description));
    if !entry.notes.is_empty() {
        markdown.push_str(&format!("\n\n---\n\n{}", notes(&entry.notes)));
    }
    let mut node = ui::node("List.Item.Detail", json!({"markdown": markdown}), vec![]);
    node["metadata"] = shared::labels("List.Item.Detail", &[("Command", entry.command.clone()), ("Type", entry.kind.clone())]);
    node
}

fn show(state: &mut Value, list: &[Entry], choices: &Value) -> Value {
    let (pinned, recent) = (keys(choices, "pinnedCommands"), keys(choices, "recentCommands"));
    let open = choices["isShowingDetail"] == true;
    let kinds: BTreeSet<&str> = list.iter().map(|entry| entry.kind.as_str()).filter(|kind| !kind.is_empty()).collect();
    let chosen = Some(ui::text(choices, "type")).filter(|kind| kinds.contains(kind)).unwrap_or("all");
    let query = ui::text(state, "query").to_lowercase();
    let fits = |entry: &&Entry| {
        let text = format!("{} {} {}", entry.name, entry.command, entry.description).to_lowercase();
        (chosen == "all" || entry.kind == chosen) && query.split_whitespace().all(|word| text.contains(word))
    };
    let mut view = View::default();
    let mut common = vec![view.action(if open { "Hide Detail" } else { "Show Detail" }, "detail", !open)];
    if !recent.is_empty() {
        common.push(view.action("Clear Recent", "clear", Value::Null));
    }
    common.push(view.action("Refresh Commands", "refresh", Value::Null));
    let mut row = |entry: &Entry| {
        let pin = pinned.contains(&entry.key);
        let data = json!({"key": entry.key, "command": entry.command});
        let actions = vec![
            view.action("Copy Command", "copy", data.clone()),
            view.action("Paste Command", "paste", data),
            view.action(if pin { "Unpin" } else { "Pin" }, "pin", entry.key.as_str()),
        ];
        let subtitle = if open { "" } else { &entry.description };
        let mut row = ui::list_item(&entry.key, &entry.name, subtitle, Some(&entry.kind), actions);
        if open {
            row["children"] = json!([detail(entry)]);
        }
        row
    };
    let named = |keys: &[String]| -> Vec<&Entry> { keys.iter().filter_map(|key| list.iter().find(|entry| entry.key == *key)).filter(&fits).collect() };
    let later: Vec<String> = recent.iter().filter(|key| !pinned.contains(key)).cloned().collect();
    let rest: Vec<&Entry> = list.iter().filter(|entry| !pinned.contains(&entry.key) && !recent.contains(&entry.key)).filter(&fits).collect();
    let mut sections = vec![];
    for (title, group) in [("Pinned".to_owned(), named(&pinned)), ("Recent".to_owned(), named(&later)), (format!("All ({})", rest.len()), rest)] {
        if !group.is_empty() {
            sections.push(ui::section(&title, group.into_iter().map(&mut row).collect()));
        }
    }
    let found = !sections.is_empty();
    if !found {
        sections.push(ui::empty("List.EmptyView", "No commands found", "Try other words or another type", &common));
    }
    let kinds: Vec<(&str, String)> = kinds.iter().map(|kind| (*kind, title_case(kind))).collect();
    let options = std::iter::once(("all", "All")).chain(kinds.iter().map(|(kind, title)| (*kind, title.as_str())));
    let menu = view.dropdown("Filter by Type", chosen, "type", options);
    let props = json!({"navigationTitle": "Bash Commands", "searchBarPlaceholder": "Search bash commands", "__hasServerSearch": true,
        "filtering": false, "isShowingDetail": open && found, "searchBarAccessory": menu, "actionIds": common});
    shared::finish(view, state, "Bash Commands", ui::node("List", props, sections))
}

fn failed(state: &mut Value, reason: &str) -> Value {
    let mut view = View::default();
    let actions = [view.action("Refresh", "refresh", Value::Null)];
    let children = vec![ui::empty("List.EmptyView", "Could not load the commands", reason, &actions)];
    shared::finish(view, state, "Bash Commands", ui::node("List", json!({"navigationTitle": "Bash Commands", "actionIds": actions}), children))
}

async fn draw(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let choices = sdk::read_store(ctx, "choices").await.unwrap_or_default();
    Ok(match load(ctx, false).await {
        Ok(list) => show(state, &list, &choices),
        Err(reason) => failed(state, &reason),
    })
}

fn remember(choices: &mut Value, key: &str) {
    let mut recent = keys(choices, "recentCommands");
    recent.retain(|known| known != key);
    recent.insert(0, key.to_owned());
    recent.truncate(RECENT);
    choices["recentCommands"] = json!(recent);
}

fn toggle_pin(choices: &mut Value, key: &str) {
    let mut pinned = keys(choices, "pinnedCommands");
    if pinned.iter().any(|known| known == key) {
        pinned.retain(|known| known != key);
    } else {
        pinned.push(key.to_owned());
        let mut recent = keys(choices, "recentCommands");
        recent.retain(|known| known != key);
        choices["recentCommands"] = json!(recent);
    }
    choices["pinnedCommands"] = json!(pinned);
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = ui::route(state, payload).unwrap_or_default();
    let change = |edit: Box<dyn FnOnce(&mut Value) + Send>| {
        sdk::update_store(ctx, "choices", move |choices| {
            edit(choices);
            Ok(())
        })
    };
    match verb.as_str() {
        "refresh" => {
            if let Err(reason) = load(ctx, true).await {
                let known = entries(&sdk::read_store(ctx, "sheet").await.unwrap_or_default()["rows"]);
                if known.is_empty() {
                    return Ok(failed(state, &reason));
                }
                let choices = sdk::read_store(ctx, "choices").await.unwrap_or_default();
                return Ok(shared::with_notice(show(state, &known, &choices), &reason, false));
            }
        }
        "copy" | "paste" => {
            let command = ui::text(&data, "command");
            if verb == "copy" {
                shared::copy(ctx, command).await?;
            } else {
                shared::paste(ctx, command).await?;
            }
            let key = ui::text(&data, "key").to_owned();
            // The command was delivered; a full disk must not turn that into a failure.
            let _ = change(Box::new(move |choices| remember(choices, &key))).await;
            let view = draw(ctx, state).await?;
            return Ok(shared::with_notice(view, if verb == "copy" { "Copied the command" } else { "Pasted the command" }, true));
        }
        "pin" => {
            let key = data.as_str().unwrap_or_default().to_owned();
            change(Box::new(move |choices| toggle_pin(choices, &key))).await?;
        }
        "clear" => {
            change(Box::new(|choices| choices["recentCommands"] = json!([]))).await?;
        }
        "detail" => {
            change(Box::new(move |choices| choices["isShowingDetail"] = data)).await?;
        }
        "type" => {
            let kind = payload["formValues"]["value"].clone();
            change(Box::new(move |choices| choices["type"] = kind)).await?;
        }
        _ => {}
    }
    draw(ctx, state).await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"query": ""});
            draw(ctx, state).await
        }
        "extension:search-text-changed" => {
            state["query"] = json!(ui::text(payload, "searchText"));
            draw(ctx, state).await
        }
        "extension:invoke-action" => act(ctx, payload, state).await,
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_names_get_their_own_key_and_broken_rows_go() {
        let list = entries(&json!([{"name": "a", "command": "a"}, {"name": "a", "command": "a -b"}, {"name": "x"}, 5, {"command": "y"}]));
        let keys: Vec<&str> = list.iter().map(|entry| entry.key.as_str()).collect();
        assert_eq!(keys, ["a", "a (2)"]);
        assert!(entries(&json!({"a": 1})).is_empty());
    }

    #[test]
    fn notes_keep_code_and_lose_other_markup() {
        assert_eq!(notes("Use `-n 5` ![x](http://a.b)\n```\nhead *x*\n```"), "Use `-n 5` \\!\\[x\\]\\(http://a\\.b\\)\n```bash\nhead *x*\n```");
        assert_eq!(notes("```\nopen"), "```bash\nopen\n```");
    }

    #[test]
    fn recent_commands_are_few_and_never_pinned() {
        let mut choices = json!({});
        for key in ["1", "2", "3", "4", "5", "6", "4"] {
            remember(&mut choices, key);
        }
        assert_eq!(keys(&choices, "recentCommands"), ["4", "6", "5", "3", "2"]);
        toggle_pin(&mut choices, "6");
        assert_eq!((keys(&choices, "recentCommands").len(), keys(&choices, "pinnedCommands")), (4, vec!["6".to_owned()]));
        toggle_pin(&mut choices, "6");
        assert!(keys(&choices, "pinnedCommands").is_empty());
        assert_eq!((title_case("ёлка"), title_case("")), ("Ёлка".into(), String::new()));
    }
}
