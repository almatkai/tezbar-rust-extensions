//! Snippets kept as Markdown, text and YAML files in folders of the person.
mod library;

use crate::kit::{self, Panel, Place};
use library::{Library, Snippet};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "usage";
const ROWS: usize = 100;
/// The largest preview of one snippet in the list.
const PREVIEW: usize = 8000;

/// The files as they were read last. Typing in the search field must not read them again.
static CACHE: Mutex<Option<Arc<Library>>> = Mutex::new(None);

fn folders(state: &Value) -> Vec<PathBuf> {
    let first = [ui::text(&state["preferences"], "folderPath")].into_iter();
    let others = ui::text(&state["preferences"], "secondaryFolderPaths").split(',');
    let mut folders: Vec<PathBuf> = vec![];
    for path in first.chain(others).map(str::trim).filter(|path| !path.is_empty()) {
        let path = kit::expand(path);
        if !folders.contains(&path) {
            folders.push(path);
        }
    }
    folders
}

async fn library(state: &Value, again: bool) -> Result<Arc<Library>, String> {
    let folders = folders(state);
    let known = CACHE.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(library) = known.filter(|library| !again && library.folders == folders) {
        return Ok(library);
    }
    let read = Arc::new(kit::blocking(move || Library::read(folders)).await?);
    *CACHE.lock().unwrap_or_else(PoisonError::into_inner) = Some(read.clone());
    Ok(read)
}

fn detail(snippet: &Snippet) -> Value {
    let mut markdown = String::new();
    if !snippet.description.is_empty() {
        let quoted: Vec<String> = snippet.description.lines().map(|line| format!("> {}", ui::escape_markdown(line))).collect();
        markdown = format!("{}\n\n", quoted.join("\n"));
    }
    let body = kit::clip(&snippet.content, PREVIEW);
    // Markdown is shown as it is, but its pictures could load something from the web.
    markdown.push_str(&if snippet.markdown { body.replace("![", "!\\[") } else { kit::code(&body, &snippet.language) });
    let mut lines = vec![Place::List.label("Name", &snippet.name), Place::List.label("Folder", &snippet.folder)];
    if !snippet.tags.is_empty() {
        let tags: Vec<(String, &str)> = snippet.tags.iter().map(|tag| (tag.clone(), "blue")).collect();
        lines.push(Place::List.tags("Tags", &tags));
    }
    kit::beside(&markdown, lines)
}

fn problem(state: &mut Value, missing: &[String]) -> Value {
    if missing.is_empty() {
        return kit::setup(state, "Choose your snippet folder", "Set the folder that holds your Markdown, text or YAML snippets in the extension settings.");
    }
    let body = format!("{} cannot be read. Choose another folder in the extension settings, or refresh when it is back.", missing.join(", "));
    kit::trouble(state, "Snippet folder not found", &body)
}

async fn show(ctx: &ExtensionContext, state: &mut Value, again: bool) -> CoreResult {
    let library = library(state, again).await?;
    if library.folders.is_empty() || library.missing.len() == library.folders.len() {
        return Ok(problem(state, &library.missing));
    }
    let usage = sdk::read_store(ctx, STORE).await.unwrap_or_default();
    let filter = usage["filter"].as_str().unwrap_or("all").to_owned();
    let filter = if library.filters().iter().any(|(id, _)| *id == filter) { filter } else { "all".to_owned() };
    let words = library::words(ui::text(state, "search"));
    let mut found: Vec<&Snippet> = library.snippets.iter().filter(|s| s.belongs(&filter) && s.matches(&words)).collect();
    let used = |snippet: &Snippet| usage["used"][snippet.id.as_str()].as_i64().unwrap_or(0);
    found.sort_by(|a, b| used(b).cmp(&used(a)).then_with(|| a.sort_key.cmp(&b.sort_key)));
    let (count, hide) = (found.len(), state["preferences"]["hideFolderInList"] == true);

    let mut view = View::default();
    let mut shared = vec![view.act("Reload Snippets", "reload", Value::Null)];
    view.shortcut(&shared[0], "r", false);
    for (index, folder) in library.folders.iter().enumerate() {
        let title = if index == 0 { "Open Snippet Folder".to_owned() } else { format!("Open {}", library::folder_name(folder)) };
        let open = view.act(&title, "open-folder", index);
        if index == 0 {
            view.shortcut(&open, "o", false);
        }
        shared.push(open);
    }
    let paste_first = state["preferences"]["primaryAction"] == "pasteToActiveApp";
    let mut rows = vec![];
    for snippet in found.into_iter().take(ROWS) {
        let copy = view.act("Copy to Clipboard", "copy-snippet", snippet.id.clone());
        let paste = view.act("Paste to Active App", "paste-snippet", snippet.id.clone());
        let mut ids = if paste_first { vec![paste, copy] } else { vec![copy, paste] };
        ids.extend(shared.iter().cloned());
        let folder = Some(snippet.folder.as_str()).filter(|folder| !hide && *folder != ".");
        let mut row = ui::list_item(&snippet.id, &snippet.name, "", folder, ids);
        row["children"] = json!([detail(snippet)]);
        rows.push(row);
    }
    let mut children = vec![kit::dropdown(&mut view, "Folder or tag", &filter, "filter", &library.filters())];
    if rows.is_empty() {
        let (title, body) = if library.snippets.is_empty() {
            ("No snippets yet", "Put .md, .txt or .yaml files in your snippet folder and reload.")
        } else {
            ("Nothing found", "Try other words, or another folder or tag.")
        };
        children.push(ui::empty("List.EmptyView", title, body, &shared));
    } else {
        let title = if count > ROWS { format!("First {ROWS} of {count} snippets") } else { "Snippets".into() };
        children.push(ui::section(&title, rows));
    }
    let root = ui::node(
        "List",
        json!({"isShowingDetail": count > 0, "filtering": false, "__hasServerSearch": true, "searchText": ui::text(state, "search"), "searchBarPlaceholder": "Search names, folders, tags and content"}),
        children,
    );
    let reply = view.finish(state, "Search Snippets", root);
    let mut trouble: Vec<String> = library.missing.iter().map(|folder| format!("{folder} not found")).collect();
    trouble.extend(library.problems.iter().cloned());
    Ok(match trouble.split_first() {
        Some((first, [])) if again => kit::with_notice(reply, first, false),
        Some((first, more)) if again => kit::with_notice(reply, &format!("{first}, and {} more problems", more.len()), false),
        _ => reply,
    })
}

async fn remember(ctx: &ExtensionContext, library: &Library, id: &str) {
    let known: Vec<String> = library.snippets.iter().map(|s| s.id.clone()).collect();
    let id = id.to_owned();
    // Without this only the order of the next list is different.
    let _ = sdk::update_store(ctx, STORE, move |store| {
        let mut used = store["used"].as_object().cloned().unwrap_or_default();
        used.retain(|id, _| known.contains(id));
        used.insert(id, json!(kit::now_ms()));
        store["used"] = Value::Object(used);
        Ok(())
    })
    .await;
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    match verb {
        "copy-snippet" | "paste-snippet" => {
            let library = library(state, false).await?;
            let id = data.as_str().unwrap_or_default();
            let snippet = library.snippets.iter().find(|s| s.id == id).ok_or("This snippet no longer exists. Reload the list.")?;
            let text = snippet.output(state["preferences"]["pasteContentScope"] == "pasteScopeFirstCodeBlock");
            if verb == "copy-snippet" {
                let reply = ui::copy_text(ctx, text, "Snippet copied").await?;
                remember(ctx, &library, id).await;
                return Ok(reply);
            }
            let reply = ctx.host("host.clipboard.pasteText", json!({"text": text})).await?;
            ui::checked(reply, "Tezbar could not paste the snippet")?;
            remember(ctx, &library, id).await;
            Ok(sdk::unchanged())
        }
        "open-folder" => {
            let folder = data.as_u64().and_then(|at| folders(state).into_iter().nth(usize::try_from(at).ok()?)).ok_or("This folder is no longer set")?;
            let reply = ctx.host("host.shell.open", json!({"target": folder.to_string_lossy()})).await?;
            ui::checked(reply, "Tezbar could not open the folder")?;
            Ok(sdk::unchanged())
        }
        "filter" => {
            let chosen = kit::field(payload, "value").to_owned();
            sdk::update_store(ctx, STORE, move |store| {
                store["filter"] = json!(chosen);
                Ok(())
            })
            .await?;
            show(ctx, state, false).await
        }
        "settings" => kit::settings(ctx).await,
        _ => show(ctx, state, true).await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => {
            *state = json!({"preferences": payload["preferences"], "search": ui::text(payload, "searchText")});
            show(ctx, state, true).await
        }
        "extension:search-text-changed" => {
            state["search"] = json!(ui::text(payload, "searchText"));
            show(ctx, state, false).await
        }
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, payload, state, &verb, &data).await,
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}
