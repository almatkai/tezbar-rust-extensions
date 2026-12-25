//! A stash of code snippets with search, import and export.
mod files;
mod language;

use crate::kit::{self, Panel};
use language::{LANGUAGES, UNKNOWN};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const STORE: &str = "stash";
const MOST: usize = 500;
const LONGEST: usize = 256 * 1024;
/// All details of the list together, below what the app takes for one view.
const SHOWN: usize = 1_200_000;
const ALL: &str = "all";
const DETECT: &str = "detect";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snippet {
    id: String,
    title: String,
    code: String,
    language: String,
}

fn parse(store: &Value) -> Result<Vec<Snippet>, String> {
    match &store["items"] {
        Value::Null => Ok(vec![]),
        items => Vec::deserialize(items).map_err(|_| "The saved snippets are damaged. Nothing was changed.".into()),
    }
}

async fn load(ctx: &ExtensionContext) -> Result<Vec<Snippet>, String> {
    parse(&sdk::read_store(ctx, STORE).await?)
}

async fn change<T: Send + 'static>(ctx: &ExtensionContext, edit: impl FnOnce(&mut Vec<Snippet>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (send, result) = std::sync::mpsc::channel();
    sdk::update_store(ctx, STORE, move |store| {
        let mut items = parse(store)?;
        let _ = send.send(edit(&mut items)?);
        store["items"] = serde_json::to_value(items).map_err(|_| "The snippets could not be saved")?;
        Ok(())
    })
    .await?;
    result.recv().map_err(|_| "The snippets could not be saved".into())
}

fn checked(title: &str, code: &str, chosen: &str) -> Result<Snippet, String> {
    let title = ui::clean_line(title, 300);
    if title.is_empty() {
        return Err("Enter a title".into());
    }
    if code.trim().is_empty() {
        return Err("Enter the code".into());
    }
    if code.len() > LONGEST {
        return Err("The code is longer than 256 KB".into());
    }
    let language = if LANGUAGES.iter().any(|(name, _)| *name == chosen) || chosen == UNKNOWN { chosen } else { language::detect(code) };
    Ok(Snippet { id: kit::new_id(), title, code: code.to_owned(), language: language.to_owned() })
}

async fn show_list(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    let items = load(ctx).await?;
    let known = |name: &str| name == ALL || name == UNKNOWN || LANGUAGES.iter().any(|(language, _)| *language == name);
    let filter = Some(ui::text(state, "filter")).filter(|f| known(f)).unwrap_or(ALL).to_owned();
    let mut view = View::default();
    let new = view.act("New Snippet", "new", Value::Null);
    view.shortcut(&new, "n", false);
    let import = view.act("Import Files", "import", Value::Null);
    view.shortcut(&import, "i", false);
    let export = view.act("Export All", "export", Value::Null);
    view.shortcut(&export, "e", true);
    let room = (SHOWN / items.len().max(1)).min(8000);
    let mut rows = vec![];
    for item in items.iter().filter(|item| filter == ALL || item.language == filter) {
        let copy = view.act("Copy Code", "copy-code", item.id.clone());
        let edit = view.act("Edit Snippet", "edit", item.id.clone());
        view.shortcut(&edit, "e", false);
        let delete = view.danger("Delete Snippet", "delete", item.id.clone());
        let show = view.act("Show Snippet", "show", item.id.clone());
        let ids = vec![copy, show, edit, new.clone(), import.clone(), export.clone(), delete];
        let mut row = ui::list_item(&item.id, &item.title, "", Some(&item.language), ids);
        row["props"]["keywords"] = json!([item.language, kit::clip(&ui::clean_line(&item.code, 600), 600)]);
        row["children"] = json!([kit::beside(&kit::code(&kit::clip(&item.code, room), language::mark(&item.language)), vec![])]);
        rows.push(row);
    }
    if rows.is_empty() {
        let (title, body) = if items.is_empty() {
            ("Your stash is empty", "Add a snippet or import files.")
        } else {
            ("No snippets in this language", "Choose another language or add a snippet.")
        };
        rows.push(ui::empty("List.EmptyView", title, body, &[new, import]));
    }
    let options: Vec<(String, String)> = [(ALL, "All Languages")]
        .into_iter()
        .chain(LANGUAGES.iter().map(|(name, _)| (*name, *name)))
        .chain([(UNKNOWN, UNKNOWN)])
        .map(|(value, title)| (value.to_owned(), title.to_owned()))
        .collect();
    rows.insert(0, kit::dropdown(&mut view, "Language", &filter, "filter", &options));
    let root = ui::node("List", json!({"isShowingDetail": !items.is_empty(), "searchBarPlaceholder": "Search snippets"}), rows);
    *state = json!({"filter": filter});
    Ok(view.finish(state, "Code Stash", root))
}

fn show_form(state: &mut Value, snippet: Option<&Snippet>) -> Value {
    let mut view = View::default();
    let (title, save) = match snippet {
        Some(snippet) => ("Edit Snippet", view.send("Save Changes", "save", snippet.id.clone())),
        None => ("New Snippet", view.send("Save Snippet", "save", Value::Null)),
    };
    let back = view.hook("back", Value::Null);
    let old = snippet.cloned().unwrap_or(Snippet { language: DETECT.into(), ..Snippet::default() });
    let options: Vec<(String, String)> = [(DETECT, "Detect Automatically")]
        .into_iter()
        .chain(LANGUAGES.iter().map(|(name, _)| (*name, *name)))
        .chain([(UNKNOWN, UNKNOWN)])
        .map(|(value, title)| (value.to_owned(), title.to_owned()))
        .collect();
    let fields = vec![
        ui::node("Form.TextField", json!({"id": "title", "title": "Title", "defaultValue": old.title, "placeholder": "What this code does"}), vec![]),
        ui::node("Form.TextArea", json!({"id": "code", "title": "Code", "defaultValue": old.code}), vec![]),
        kit::choice("language", "Language", &old.language, &options),
    ];
    let root = ui::node("Form", json!({"actionIds": [save], "backActionId": back}), fields);
    view.finish(state, title, root)
}

fn show_one(state: &mut Value, item: &Snippet) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Copy Code", "copy-code", item.id.clone()), view.act("Edit Snippet", "edit", item.id.clone())];
    let back = view.hook("back", Value::Null);
    let markdown = kit::code(&item.code, language::mark(&item.language));
    let mut root = ui::node("Detail", json!({"markdown": markdown, "actionIds": actions, "backActionId": back}), vec![]);
    root["metadata"] = kit::Place::Detail.metadata(vec![
        kit::Place::Detail.label("Title", &item.title),
        kit::Place::Detail.label("Language", &item.language),
        kit::Place::Detail.label("Lines", &item.code.lines().count().to_string()),
    ]);
    view.finish(state, "Snippet", root)
}

fn show_import(state: &mut Value) -> Value {
    let mut view = View::default();
    let import = view.send("Import", "import-files", Value::Null);
    let back = view.hook("back", Value::Null);
    let picker = json!({"id": "files", "title": "Files or Folders", "allowMultipleSelection": true, "canChooseDirectories": true, "canChooseFiles": true});
    let hint = "Each text file becomes one snippet named after the file. Pictures, sound, video and other files that are not text are left out.";
    let fields = vec![ui::node("Form.FilePicker", picker, vec![]), ui::node("Form.Description", json!({"text": hint}), vec![])];
    let root = ui::node("Form", json!({"actionIds": [import], "backActionId": back}), fields);
    view.finish(state, "Import Files", root)
}

async fn find(ctx: &ExtensionContext, data: &Value) -> Result<Snippet, String> {
    let id = data.as_str().unwrap_or_default();
    load(ctx).await?.into_iter().find(|item| item.id == id).ok_or_else(|| "This snippet no longer exists".into())
}

async fn save(ctx: &ExtensionContext, payload: &Value, id: &Value) -> Result<(), String> {
    let mut snippet = checked(kit::field(payload, "title"), kit::field(payload, "code"), kit::field(payload, "language"))?;
    let id = id.as_str().map(str::to_owned);
    change(ctx, move |items| {
        match id {
            Some(id) => {
                let old = items.iter_mut().find(|item| item.id == id).ok_or("This snippet no longer exists")?;
                snippet.id = id;
                *old = snippet;
            }
            None if items.len() >= MOST => return Err("The stash is full: it holds 500 snippets".into()),
            None => items.insert(0, snippet),
        }
        Ok(())
    })
    .await
}

async fn delete(ctx: &ExtensionContext, state: &mut Value, id: &Value) -> CoreResult {
    let snippet = find(ctx, id).await?;
    let question = format!("Delete “{}”?", kit::clip(&snippet.title, 80));
    if !kit::confirm(ctx, &question, "The snippet cannot be restored.", "Delete").await? {
        return Ok(sdk::unchanged());
    }
    change(ctx, move |items| {
        items.retain(|item| item.id != snippet.id);
        Ok(())
    })
    .await?;
    Ok(kit::with_notice(show_list(ctx, state).await?, "Snippet deleted", true))
}

async fn import(ctx: &ExtensionContext, state: &mut Value, payload: &Value) -> CoreResult {
    let paths: Vec<String> = kit::list(&payload["formValues"]["files"]).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    if paths.is_empty() {
        return Err("Choose files or folders first".into());
    }
    let found = tokio::task::spawn_blocking(move || files::collect(&paths)).await.map_err(|_| "The files could not be read")?;
    if found.texts.is_empty() {
        return Err("There are no text files in this selection".into());
    }
    let (texts, mut skipped) = (found.texts, found.skipped);
    let (added, full) = change(ctx, move |items| {
        let (before, offered) = (items.len(), texts.len());
        for (title, code) in texts.into_iter().take(MOST.saturating_sub(before)) {
            items.push(checked(&title, &code, DETECT)?);
        }
        let added = items.len() - before;
        Ok((added, offered - added))
    })
    .await?;
    skipped += full;
    let mut notice = format!("Imported {added} snippet{}", if added == 1 { "" } else { "s" });
    if skipped > 0 {
        notice.push_str(&format!(", left out {skipped}"));
    }
    if full > 0 {
        notice.push_str(". The stash is full: it holds 500 snippets.");
    }
    Ok(kit::with_notice(show_list(ctx, state).await?, &notice, full == 0))
}

async fn export(ctx: &ExtensionContext) -> CoreResult {
    let items = load(ctx).await?;
    if items.is_empty() {
        return Err("There is nothing to export yet".into());
    }
    let count = items.len();
    let texts: Vec<(String, String)> = items.into_iter().map(|item| (item.title, item.code)).collect();
    let date = chrono::Local::now().format("%d-%m-%Y").to_string();
    let file = tokio::task::spawn_blocking(move || {
        let folder = files::downloads().ok_or("The Downloads folder was not found")?;
        files::export(&folder, &date, &texts)
    })
    .await
    .map_err(|_| "The export could not be written")??;
    let notice = format!("Exported {count} snippet{} to {file} in Downloads", if count == 1 { "" } else { "s" });
    Ok(ui::toast(&notice, "", true))
}

async fn act(ctx: &ExtensionContext, payload: &Value, state: &mut Value, verb: &str, data: &Value) -> CoreResult {
    match verb {
        "new" => Ok(show_form(state, None)),
        "edit" => Ok(show_form(state, Some(&find(ctx, data).await?))),
        "show" => Ok(show_one(state, &find(ctx, data).await?)),
        "copy-code" => ui::copy_text(ctx, &find(ctx, data).await?.code, "Code copied").await,
        "import" => Ok(show_import(state)),
        "import-files" => import(ctx, state, payload).await,
        "export" => export(ctx).await,
        "delete" => delete(ctx, state, data).await,
        "save" => {
            save(ctx, payload, data).await?;
            Ok(kit::with_notice(show_list(ctx, state).await?, "Snippet saved", true))
        }
        "filter" => {
            state["filter"] = json!(kit::field(payload, "value"));
            show_list(ctx, state).await
        }
        _ => show_list(ctx, state).await,
    }
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => show_list(ctx, state).await,
        "extension:invoke-action" => match ui::route(state, payload) {
            Some((verb, data)) => act(ctx, payload, state, &verb, &data).await,
            None => Ok(sdk::unchanged()),
        },
        _ => Ok(sdk::unchanged()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snippet_needs_a_title_and_code() {
        assert!(checked(" ", "x", "Go").is_err() && checked("a", " \n", "Go").is_err());
        assert!(checked("a", &"я".repeat(LONGEST), "Go").is_err());
        assert_eq!(checked("a\nb", "fn main() {}", "Go").unwrap().language, "Go");
        let detected = checked("Привет 👋", "fn main() { let x = 1; }", DETECT).unwrap();
        assert_eq!((detected.title.as_str(), detected.language.as_str()), ("Привет 👋", "Rust"));
    }

    #[test]
    fn a_damaged_store_is_not_an_empty_one() {
        assert_eq!(parse(&json!({})).unwrap(), []);
        assert_eq!(parse(&json!({"items": [{"title": "a"}]})).unwrap()[0].title, "a");
        assert!(parse(&json!({"items": "gone"})).is_err());
    }
}
