//! Prompt Stash: your own prompts with tags, saved on this computer, and as a JSON file.
//!
//! A prompt is `{id, title, content, tags, isFavorite, createdAt, updatedAt}`, in the store and in
//! the file, so that files of the original extension can be imported.
use crate::kit::{self, Panel};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "prompts";
const SCHEMA: &str = "prompt-stash-export";
const VERSION: u64 = 1;
const MAX_PROMPTS: usize = 3000;
const MAX_ROWS: usize = 100;
const MAX_FILE: u64 = 20 * 1024 * 1024;
const TAGS: [(&str, &str); 19] = [
    ("chatgpt", "ChatGPT"),
    ("writing", "Writing"),
    ("code", "Code"),
    ("research", "Research"),
    ("creative", "Creative"),
    ("quick", "Quick"),
    ("detailed", "Detailed"),
    ("education", "Education"),
    ("business", "Business"),
    ("marketing", "Marketing"),
    ("analysis", "Analysis"),
    ("translation", "Translation"),
    ("productivity", "Productivity"),
    ("social-media", "Social Media"),
    ("seo", "SEO"),
    ("email", "Email"),
    ("story", "Story"),
    ("academic", "Academic"),
    ("technical", "Technical"),
];

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => {
            *state = json!({"tag": "all"});
            ("start".to_owned(), Value::Null)
        }
        "extension:invoke-action" => ui::route(state, payload).unwrap_or(("draw".into(), Value::Null)),
        "extension:search-text-changed" => ("search".to_owned(), Value::Null),
        _ => return Ok(sdk::unchanged()),
    };
    match command {
        "export-prompts" if op == "extension:run-command" => export(ctx).await,
        "export-prompts" => Ok(sdk::unchanged()),
        "import-prompts" => import(ctx, &verb, payload, state).await,
        _ => index(ctx, &verb, data.as_str().unwrap_or_default(), payload, state).await,
    }
}

// ---- The store

/// The saved prompts, the last changed one first.
async fn load(ctx: &ExtensionContext) -> Result<Vec<Value>, String> {
    let store = sdk::read_store(ctx, STORE).await.map_err(|_| "Your saved prompts could not be read")?;
    let mut prompts = kit::list(&store["items"]).to_vec();
    let changed = |p: &Value| p["updatedAt"].as_str().and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|t| t.timestamp_millis());
    prompts.sort_by_key(|p| std::cmp::Reverse((changed(p), p["isFavorite"] == true)));
    Ok(prompts)
}

async fn change<T, F>(ctx: &ExtensionContext, edit: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&mut Vec<Value>) -> Result<T, String> + Send + 'static,
{
    let (send, result) = tokio::sync::oneshot::channel();
    let saved = sdk::update_store(ctx, STORE, move |store| {
        let made = edit(kit::entries(store, "items")?)?;
        let _ = send.send(made);
        Ok(())
    });
    saved.await?;
    result.await.map_err(|_| "Your prompts could not be saved".into())
}

fn stamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn find<'a>(prompts: &'a [Value], id: &str) -> Result<&'a Value, String> {
    prompts.iter().find(|p| p["id"] == id).ok_or_else(|| "This prompt no longer exists".into())
}

// ---- The list and its screens

async fn index(ctx: &ExtensionContext, verb: &str, id: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "copy" => {
            let prompts = load(ctx).await?;
            return ui::copy_text(ctx, ui::text(find(&prompts, id)?, "content"), "Prompt copied").await;
        }
        "create" => {
            let chosen = if payload["preferences"]["autoInsertSelectedPrompt"] == true { kit::selection(ctx).await } else { None };
            return Ok(form(state, &json!({"content": chosen.unwrap_or_default()})));
        }
        "edit" => return Ok(form(state, find(&load(ctx).await?, id)?)),
        "view" => return Ok(detail(state, find(&load(ctx).await?, id)?)),
        "save" => {
            let prompt = submitted(payload, state)?;
            let id = id.to_owned();
            let done = if id.is_empty() { "Prompt saved" } else { "Prompt updated" };
            change(ctx, move |all| save(all, &id, prompt)).await?;
            return Ok(kit::with_notice(list(ctx, state).await?, done));
        }
        "delete" => {
            let prompts = load(ctx).await?;
            let title = ui::clean_line(ui::text(find(&prompts, id)?, "title"), 200);
            if !kit::confirm(ctx, &format!("Delete \"{title}\"?"), "The prompt is removed from this computer.", "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let id = id.to_owned();
            change(ctx, move |all| {
                all.retain(|p| p["id"] != id.as_str());
                Ok(())
            })
            .await?;
            return Ok(kit::with_notice(list(ctx, state).await?, "Prompt deleted"));
        }
        "tag" => state["tag"] = json!(kit::field(payload, "value")),
        "search" => {
            state["search"] = json!(ui::clean_line(ui::text(payload, "searchText"), 400));
            // A form or a prompt is open.
            if state["screen"] != "list" {
                return Ok(sdk::unchanged());
            }
        }
        _ => {}
    }
    list(ctx, state).await
}

fn matches(prompt: &Value, words: &[String]) -> bool {
    let tags = kit::list(&prompt["tags"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
    let all = format!("{} {tags} {}", ui::text(prompt, "title"), ui::text(prompt, "content")).to_lowercase();
    words.iter().all(|word| all.contains(word.as_str()))
}

async fn list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let prompts = load(ctx).await?;
    state["screen"] = json!("list");
    let tag = ui::text(state, "tag").to_owned();
    let words: Vec<String> = ui::text(state, "search").to_lowercase().split_whitespace().map(str::to_owned).collect();
    let fits = |p: &&Value| match tag.as_str() {
        "all" | "" => true,
        "favorite" => p["isFavorite"] == true,
        tag => kit::list(&p["tags"]).iter().any(|t| t == tag),
    };
    let found: Vec<&Value> = prompts.iter().filter(fits).filter(|p| matches(p, &words)).collect();
    let mut view = View::default();
    let options = [("all", "All"), ("favorite", "Favorite")].into_iter().chain(TAGS);
    let mut dropdown = view.dropdown("Filter by tag", &tag, "tag", options);
    dropdown["props"]["actionId"] = json!(view.hook("tag", Value::Null));
    let create = view.act("Create Prompt", "create", Value::Null);
    let shown = found.len().min(MAX_ROWS);
    // A view holds at most 2 MB. "View Prompt" shows all of a long one.
    let room = 1_200_000 / shown.max(1);
    let rows: Vec<Value> = found
        .iter()
        .take(MAX_ROWS)
        .map(|prompt| {
            let (id, content) = (ui::text(prompt, "id"), ui::text(prompt, "content"));
            let actions = vec![
                view.act("Copy Prompt", "copy", id),
                create.clone(),
                view.act("View Prompt", "view", id),
                view.act("Edit Prompt", "edit", id),
                view.act("Delete Prompt", "delete", id),
            ];
            let star = if prompt["isFavorite"] == true { "★" } else { "" };
            let mut row = ui::list_item(id, &ui::clean_line(ui::text(prompt, "title"), 400), "", Some(star), actions);
            kit::panel(&mut row, &kit::answer_markdown(&kit::clip(content, room)), vec![]);
            row
        })
        .collect();
    let children = if rows.is_empty() {
        let (title, text) = if prompts.is_empty() { ("No prompts yet", "Create your first prompt") } else { ("No prompt found", "Try another word or tag") };
        vec![ui::empty("List.EmptyView", title, text, &[create])]
    } else if found.len() > MAX_ROWS {
        vec![ui::section(&format!("The first {MAX_ROWS} of {}. Search to find the others.", found.len()), rows)]
    } else {
        rows
    };
    let props = json!({
        "navigationTitle": "Prompt Stash",
        "searchBarPlaceholder": "Search prompts",
        "searchBarAccessory": dropdown,
        "__hasServerSearch": true,
        "filtering": false,
        "isShowingDetail": shown > 0,
    });
    Ok(kit::show(view, state, "Prompt Stash", ui::node("List", props, children)))
}

fn detail(state: &mut Value, prompt: &Value) -> Value {
    state["screen"] = json!("detail");
    let id = ui::text(prompt, "id");
    let mut view = View::default();
    let actions = vec![view.act("Copy Prompt", "copy", id), view.act("Edit Prompt", "edit", id), view.act("Back to Prompts", "back", Value::Null)];
    let back = view.hook("back", Value::Null);
    let props = json!({"markdown": kit::answer_markdown(ui::text(prompt, "content")), "actionIds": actions, "backActionId": back});
    let mut root = ui::node("Detail", props, vec![]);
    let tags = kit::list(&prompt["tags"]).iter().filter_map(Value::as_str).take(100).map(|tag| {
        let title = TAGS.iter().find(|(known, _)| *known == tag).map_or(tag, |(_, title)| title);
        ui::node("Detail.Metadata.TagList.Item", json!({"text": ui::clean_line(title, 100)}), vec![])
    });
    let tags: Vec<Value> = tags.collect();
    if !tags.is_empty() {
        root["metadata"] = ui::node("Detail.Metadata", json!({}), vec![ui::node("Detail.Metadata.TagList", json!({"title": "Tags"}), tags)]);
    }
    kit::show(view, state, &ui::clean_line(ui::text(prompt, "title"), 200), root)
}

/// A form for a new prompt, or for one that has an id. Every form has new field ids, because the
/// app keeps what is typed by id.
fn form(state: &mut Value, prompt: &Value) -> Value {
    let number = kit::size(&state["form"], 0) + 1;
    state["form"] = json!(number);
    state["screen"] = json!("form");
    let id = |name: &str| format!("{name}-{number}");
    let known = ui::text(prompt, "id");
    let title = if known.is_empty() { "Create Prompt" } else { "Edit Prompt" };
    let mut view = View::default();
    let save = view.send(title, "save", known);
    let back = view.hook("back", Value::Null);
    // Tags that came with an import stay, although they are not in the list above.
    let chosen: Vec<&str> = kit::list(&prompt["tags"]).iter().filter_map(Value::as_str).collect();
    let own = chosen.iter().filter(|t| !TAGS.iter().any(|(known, _)| known == *t)).map(|t| (*t, *t));
    let tags = TAGS.into_iter().chain(own).map(|(value, title)| ui::node("Form.TagPicker.Item", json!({"value": value, "title": title}), vec![]));
    let tags = tags.collect();
    let fields = vec![
        kit::input("Form.TextField", &id("title"), "Title", ui::text(prompt, "title"), "What the prompt is for"),
        kit::input("Form.TextArea", &id("content"), "Prompt", ui::text(prompt, "content"), "The text of the prompt. Markdown works."),
        ui::node("Form.TagPicker", json!({"id": id("tags"), "title": "Tags", "defaultValue": chosen}), tags),
        ui::node("Form.Checkbox", json!({"id": id("favorite"), "label": "Favorite", "defaultValue": prompt["isFavorite"] == true}), vec![]),
    ];
    let root = ui::node("Form", json!({"navigationTitle": title, "actionIds": [save], "backActionId": back}), fields);
    kit::show(view, state, title, root)
}

/// The checked values of the form.
fn submitted(payload: &Value, state: &Value) -> CoreResult {
    let value = |name: &str| &payload["formValues"][format!("{name}-{}", kit::size(&state["form"], 0))];
    let title = ui::clean_line(value("title").as_str().unwrap_or_default(), 4000);
    let content = value("content").as_str().unwrap_or_default().trim();
    let tags: Vec<&str> = kit::list(value("tags")).iter().filter_map(Value::as_str).collect();
    for (name, length, low, high) in [("title", title.chars().count(), 3, 100), ("prompt", content.chars().count(), 10, 18_000)] {
        if length < low {
            return Err(format!("The {name} needs at least {low} characters"));
        }
        if length > high {
            return Err(format!("The {name} can have at most {high} characters. It has {length}."));
        }
    }
    if tags.len() > 10 {
        return Err("Choose at most 10 tags".into());
    }
    let favorite = value("favorite") == &json!(true) || value("favorite") == "true";
    Ok(json!({"title": title, "content": content, "tags": tags, "isFavorite": favorite}))
}

/// Adds the prompt, or changes the one with this id.
fn save(all: &mut Vec<Value>, id: &str, mut prompt: Value) -> Result<(), String> {
    prompt["updatedAt"] = json!(stamp());
    if id.is_empty() {
        if all.len() >= MAX_PROMPTS {
            return Err(format!("Tezbar keeps at most {MAX_PROMPTS} prompts. Delete some first."));
        }
        prompt["id"] = json!(kit::new_id());
        prompt["createdAt"] = prompt["updatedAt"].clone();
        all.push(prompt);
        return Ok(());
    }
    let old = all.iter_mut().find(|p| p["id"] == id).ok_or("This prompt no longer exists")?;
    prompt["id"] = json!(id);
    prompt["createdAt"] = old["createdAt"].clone();
    *old = prompt;
    Ok(())
}

// ---- Files

/// Tests write into their own folder.
#[cfg(feature = "fixture-network")]
fn downloads() -> Option<PathBuf> {
    std::env::var_os("TEZBAR_PORT_FIXTURE_DOWNLOADS").map(PathBuf::from)
}

#[cfg(not(feature = "fixture-network"))]
fn downloads() -> Option<PathBuf> {
    dirs::download_dir()
}

async fn export(ctx: &ExtensionContext) -> CoreResult {
    let prompts = load(ctx).await?;
    if prompts.is_empty() {
        return Err("There are no prompts to export".into());
    }
    let count = prompts.len();
    let folder = downloads().ok_or("Your Downloads folder was not found")?;
    let content = json!({"$schema": SCHEMA, "version": VERSION, "exportedAt": stamp(), "count": count, "prompts": prompts});
    let content = serde_json::to_string_pretty(&content).map_err(|_| "The prompts could not be written")?;
    let name = tokio::task::spawn_blocking(move || write_new(&folder, &content)).await.map_err(|_| "The file could not be written")??;
    Ok(sdk::no_view(&format!("{} exported to {name} in Downloads", kit::plural(count, "prompt"))))
}

/// Writes a file that did not exist before and returns its name.
fn write_new(folder: &Path, content: &str) -> Result<String, String> {
    let start = format!("prompt-stash-{}", chrono::Local::now().format("%Y-%m-%dT%H-%M-%S"));
    for number in 1..100 {
        let name = if number == 1 { format!("{start}.json") } else { format!("{start}-{number}.json") };
        match std::fs::File::create_new(folder.join(&name)) {
            Ok(mut file) => {
                return match file.write_all(content.as_bytes()) {
                    Ok(()) => Ok(name),
                    Err(_) => {
                        drop(file);
                        let _ = std::fs::remove_file(folder.join(&name));
                        Err("The file could not be written. Is the disk full?".into())
                    }
                };
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => break,
        }
    }
    Err("Tezbar could not write into your Downloads folder".into())
}

async fn import(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match verb {
        "import" => {}
        "search" => return Ok(sdk::unchanged()),
        _ => return Ok(import_form(state)),
    }
    let files = &payload["formValues"]["files"];
    let file = kit::list(files).first().unwrap_or(files).as_str().filter(|f| !f.is_empty());
    let path = PathBuf::from(file.ok_or("Choose a file first")?);
    let strategy = kit::field(payload, "strategy").to_owned();
    let prompts = tokio::task::spawn_blocking(move || read_file(&path)).await.map_err(|_| "The file could not be read")??;
    let [added, replaced, skipped] = change(ctx, move |all| merge(all, prompts, &strategy)).await?;
    let mut view = View::default();
    let again = view.act("Import Another File", "form", Value::Null);
    let body = format!("{added} added, {replaced} replaced, {skipped} skipped.");
    Ok(kit::message(view, state, "Import complete", &body, vec![again]))
}

fn import_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let action = view.send("Import Prompts", "import", Value::Null);
    let options = [("skip", "Skip It"), ("replace", "Replace the Saved One"), ("duplicate", "Add It as a New One")];
    let options: Vec<(String, String)> = options.iter().map(|(value, title)| ((*value).into(), (*title).into())).collect();
    let fields = vec![
        ui::node("Form.FilePicker", json!({"id": "files", "title": "Export File", "allowMultipleSelection": false}), vec![]),
        kit::choice("strategy", "If a Prompt Is Already Saved", "skip", &options),
        kit::hint("", "Choose a JSON file made by Export Prompts."),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Import Prompts", "actionIds": [action]}), fields);
    kit::show(view, state, "Import Prompts", root)
}

fn read_file(path: &Path) -> Result<Vec<Value>, String> {
    let file = std::fs::File::open(path).map_err(|_| "The file could not be opened")?;
    let mut bytes = vec![];
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|_| "The file could not be read")?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("The file is larger than 20 MB".into());
    }
    parse(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
}

/// The valid prompts of an export file, or of a plain list of prompts.
fn parse(bytes: &[u8]) -> Result<Vec<Value>, String> {
    let file: Value = serde_json::from_slice(bytes).map_err(|_| "The file is not valid JSON")?;
    let prompts = match &file {
        Value::Array(list) => list,
        Value::Object(_) if file["$schema"] == SCHEMA => {
            if file["version"].as_u64().is_none_or(|v| v > VERSION) {
                return Err("The file was made by a newer version of Prompt Stash".into());
            }
            file["prompts"].as_array().ok_or("The file has no list of prompts")?
        }
        _ => return Err("This is not an export file of Prompt Stash".into()),
    };
    let mut seen = HashSet::new();
    let valid: Vec<Value> = prompts.iter().filter_map(|p| read_prompt(p, &mut seen)).collect();
    if valid.is_empty() { Err("The file contains no valid prompts".into()) } else { Ok(valid) }
}

/// The known fields of a prompt, or `None` when one is missing or the id came before.
fn read_prompt(raw: &Value, seen: &mut HashSet<String>) -> Option<Value> {
    let (id, title, content) = (raw["id"].as_str()?, raw["title"].as_str()?, raw["content"].as_str()?);
    let tags = raw["tags"].as_array()?.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?;
    let favorite = raw["isFavorite"].as_bool()?;
    if id.is_empty() || content.len() > kit::MAX_TEXT || !seen.insert(id.to_owned()) {
        return None;
    }
    let mut prompt = json!({"id": id, "title": title, "content": content, "tags": tags, "isFavorite": favorite});
    prompt["createdAt"] = raw["createdAt"].as_str().map_or_else(|| json!(stamp()), |t| json!(t));
    if let Some(time) = raw["updatedAt"].as_str() {
        prompt["updatedAt"] = json!(time);
    }
    Some(prompt)
}

/// Returns how many were added, replaced and skipped.
fn merge(all: &mut Vec<Value>, prompts: Vec<Value>, strategy: &str) -> Result<[usize; 3], String> {
    let mut counts = [0; 3];
    for mut prompt in prompts {
        let known = all.iter().position(|p| p["id"] == prompt["id"]);
        match (known, strategy) {
            (Some(at), "replace") => {
                all[at] = prompt;
                counts[1] += 1;
                continue;
            }
            (Some(_), "duplicate") => prompt["id"] = json!(kit::new_id()),
            (Some(_), _) => {
                counts[2] += 1;
                continue;
            }
            (None, _) => {}
        }
        if all.len() >= MAX_PROMPTS {
            return Err(format!("Tezbar keeps at most {MAX_PROMPTS} prompts, and this file has too many. Nothing was imported."));
        }
        all.push(prompt);
        counts[0] += 1;
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(id: &str, title: &str) -> Value {
        json!({"id": id, "title": title, "content": "Some content", "tags": ["code"], "isFavorite": false, "extra": 1})
    }

    #[test]
    fn files_are_checked_before_they_are_used() {
        let whole = json!({"$schema": SCHEMA, "version": 1, "prompts": [prompt("1", "a"), prompt("1", "again"), {"id": 2}, prompt("3", "Привет")]});
        let read = parse(whole.to_string().as_bytes()).unwrap();
        assert_eq!(read.iter().map(|p| ui::text(p, "title")).collect::<Vec<_>>(), ["a", "Привет"]);
        assert!(read[0]["extra"].is_null() && read[0]["createdAt"].is_string());
        assert_eq!(parse(json!([prompt("1", "a")]).to_string().as_bytes()).unwrap().len(), 1);
        for (bad, words) in [
            ("{", "valid JSON"),
            ("{}", "not an export file"),
            ("5", "not an export file"),
            ("[]", "no valid prompts"),
            (r#"{"$schema":"prompt-stash-export","version":2,"prompts":[]}"#, "newer version"),
            (r#"{"$schema":"prompt-stash-export","version":1}"#, "no list"),
        ] {
            assert!(parse(bad.as_bytes()).unwrap_err().contains(words), "{bad}");
        }
    }

    #[test]
    fn a_known_prompt_is_handled_as_chosen() {
        for (strategy, counts, titles) in [("skip", [1, 0, 1], vec!["old", "b"]), ("replace", [1, 1, 0], vec!["new", "b"]), ("duplicate", [2, 0, 0], vec!["old", "new", "b"])] {
            let mut all = vec![prompt("1", "old")];
            assert_eq!(merge(&mut all, vec![prompt("1", "new"), prompt("2", "b")], strategy), Ok(counts));
            assert_eq!(all.iter().map(|p| ui::text(p, "title")).collect::<Vec<_>>(), titles);
            assert_eq!(all.iter().map(|p| ui::text(p, "id")).collect::<HashSet<_>>().len(), all.len());
        }
    }

    #[test]
    fn form_values_are_checked_in_characters() {
        let state = json!({"form": 1});
        let send = |title: &str, content: &str, tags: usize| {
            submitted(&json!({"formValues": {"title-1": title, "content-1": content, "tags-1": vec!["code"; tags], "favorite-1": true}}), &state)
        };
        assert_eq!(send(" Имя ", "Десять бук", 1).unwrap(), json!({"title": "Имя", "content": "Десять бук", "tags": ["code"], "isFavorite": true}));
        assert!(send("ab", "long enough text", 0).unwrap_err().contains("title needs at least 3"));
        assert!(send("abc", "short", 0).unwrap_err().contains("prompt needs at least 10"));
        assert!(send(&"я".repeat(101), "long enough text", 0).unwrap_err().contains("at most 100"));
        assert!(send("abc", &"👋".repeat(18_000), 0).is_ok());
        assert!(send("abc", "long enough text", 11).unwrap_err().contains("10 tags"));
        assert!(submitted(&json!({}), &state).is_err());
    }

    #[test]
    fn an_export_never_overwrites_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let first = write_new(folder.path(), "1").unwrap();
        let second = write_new(folder.path(), "2").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(folder.path().join(first)).unwrap(), "1");
        assert!(write_new(&folder.path().join("missing"), "1").is_err());
    }
}
