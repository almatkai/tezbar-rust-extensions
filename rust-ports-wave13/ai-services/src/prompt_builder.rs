//! Prompt Builder: a form that puts a prompt together, with templates that can be exported to
//! and imported from a JSON file. Everything stays on this computer.
use crate::kit::{self, Panel};
use serde_json::{json, Map, Value};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const TONES: &[&str] = &["None", "Friendly", "Conversational", "Neutral", "Formal", "Professional", "Technical", "Academic", "Persuasive", "Empathetic"];
const CREATIVITY: &[&str] = &["None", "Low", "Medium", "High"];
const TEXTS: &[&str] = &["role", "task", "reference", "format", "audience", "example", "meta"];
const SWITCHES: &[&str] = &["noEmDash", "reasoning", "sources", "summary"];
const MAX_TEMPLATES: usize = 500;
const MAX_FILE: u64 = 2 * 1024 * 1024;
const FILE_NAME: &str = "prompt-templates.json";

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match op {
        "extension:run-command" => Default::default(),
        "extension:invoke-action" => ui::route(state, payload).unwrap_or_default(),
        _ => return Ok(sdk::unchanged()),
    };
    let Ok(store) = sdk::read_store(ctx, "templates").await else {
        let mut view = View::default();
        let actions = vec![view.act("Try Again", "retry", Value::Null)];
        return Ok(kit::message(view, state, "Could not read your templates", "The template file is damaged or in use.", actions));
    };
    let templates = kit::list(&store["templates"]);
    let result = match command {
        "export" => export(ctx, &verb, payload, state, templates).await,
        "import" => import(ctx, &verb, payload, state).await,
        _ => build(ctx, &verb, data, payload, state, templates).await,
    };
    match result {
        // The app shows only a general text for a failed action.
        Err(reason) if op == "extension:invoke-action" => Ok(kit::notice(&reason)),
        other => other,
    }
}

async fn change<F, T>(ctx: &ExtensionContext, edit: F) -> Result<(Vec<Value>, T), String>
where
    F: FnOnce(&mut Vec<Value>) -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    let (send, receive) = std::sync::mpsc::channel();
    let store = sdk::update_store(ctx, "templates", move |store| {
        let mut list = kit::list(&store["templates"]).to_vec();
        let result = edit(&mut list)?;
        store["templates"] = json!(list);
        let _ = send.send(result);
        Ok(())
    })
    .await?;
    let result = receive.try_recv().map_err(|_| "The templates could not be saved")?;
    Ok((kit::list(&store["templates"]).to_vec(), result))
}

// ---- Values and the finished prompt

fn blank() -> Value {
    let mut values = Map::new();
    values.extend(TEXTS.iter().map(|k| ((*k).to_owned(), json!(""))));
    values.extend(SWITCHES.iter().map(|k| ((*k).to_owned(), json!(false))));
    values.insert("tone".into(), json!("None"));
    values.insert("creativity".into(), json!("None"));
    Value::Object(values)
}

/// Keeps the known fields of `source` that have the right type.
fn values_of(source: &Value) -> Value {
    let mut values = blank();
    if let Some(map) = values.as_object_mut() {
        for (key, value) in map.iter_mut() {
            if fits(key, &source[key.as_str()]) {
                *value = source[key.as_str()].clone();
            }
        }
    }
    values
}

fn fits(key: &str, value: &Value) -> bool {
    match key {
        "tone" => value.as_str().is_some_and(|v| TONES.contains(&v)),
        "creativity" => value.as_str().is_some_and(|v| CREATIVITY.contains(&v)),
        _ if SWITCHES.contains(&key) => value.is_boolean(),
        _ if TEXTS.contains(&key) => value.is_string(),
        _ => false,
    }
}

/// Requirements are separated by commas or lines. A comma inside a number does not separate.
fn requirements(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut found, mut part) = (vec![], String::new());
    for (i, c) in chars.iter().enumerate() {
        let digit = |at: Option<usize>| at.and_then(|n| chars.get(n)).is_some_and(char::is_ascii_digit);
        if *c == '\n' || (*c == ',' && !(digit(i.checked_sub(1)) && digit(Some(i + 1)))) {
            found.push(std::mem::take(&mut part));
        } else {
            part.push(*c);
        }
    }
    found.push(part);
    found.iter().map(|p| p.trim().trim_start_matches("- ").to_owned()).filter(|p| !p.is_empty()).collect()
}

fn prompt(values: &Value) -> String {
    let get = |key: &str| ui::text(values, key).trim();
    let mut parts: Vec<String> = vec![];
    if !get("role").is_empty() {
        parts.push(format!("Role: {}", get("role")));
    }
    parts.push(format!("Task:\n{}", get("task")));
    if !get("reference").is_empty() {
        parts.push(format!("Material to work with:\n{}", get("reference")));
    }
    let list = requirements(get("format"));
    if !list.is_empty() {
        parts.push(format!("Requirements:\n- {}", list.join("\n- ")));
    }
    if !get("audience").is_empty() {
        parts.push(format!("Write for: {}", get("audience")));
    }
    if !matches!(get("tone"), "" | "None") {
        parts.push(format!("Tone: {}", get("tone").to_lowercase()));
    }
    match get("creativity") {
        "Low" => parts.push("Stay with the obvious, proven solution.".into()),
        "Medium" => parts.push("Add a fresh idea where it helps.".into()),
        "High" => parts.push("Take creative risks and look for unusual ideas.".into()),
        _ => {}
    }
    if !get("example").is_empty() {
        parts.push(format!("Example of the result I want:\n{}", get("example")));
    }
    if !get("meta").is_empty() {
        parts.push(get("meta").to_owned());
    }
    for (key, line) in [
        ("reasoning", "Show in plain language how you reach your answer."),
        ("sources", "Name the sources behind your claims."),
        ("summary", "Close with a short summary of the main points."),
        ("noEmDash", "Do not use em dashes; write commas or full stops."),
    ] {
        if values[key] == true {
            parts.push(line.into());
        }
    }
    parts.join("\n\n")
}

// ---- Prompt Builder

/// Shows other values than the ones typed. New field ids are needed for that: the app keeps
/// what is typed in a field for as long as its id stays.
fn refill(state: &mut Value, values: Value) {
    state["form"] = json!(state["form"].as_u64().unwrap_or(0) + 1);
    state["values"] = values;
}

fn field_id(state: &Value, key: &str) -> String {
    format!("{key}~{}", state["form"])
}

/// The submitted fields. A field that was not sent keeps its last value.
fn submitted(payload: &Value, state: &Value) -> Value {
    let mut values = values_of(&state["values"]);
    if let Some(map) = values.as_object_mut() {
        for (key, value) in map.iter_mut() {
            let sent = &payload["formValues"][field_id(state, key)];
            if fits(key, sent) {
                *value = sent.clone();
            }
        }
    }
    values
}

fn title_of(templates: &[Value], id: &str) -> String {
    templates.iter().find(|t| t["id"] == id).map(|t| ui::text(t, "title").to_owned()).unwrap_or_default()
}

async fn build(ctx: &ExtensionContext, verb: &str, data: Value, payload: &Value, state: &mut Value, templates: &[Value]) -> CoreResult {
    if !state["form"].is_u64() {
        refill(state, blank());
    }
    if matches!(verb, "copy" | "preview" | "save" | "update") {
        state["values"] = submitted(payload, state);
        if ui::text(&state["values"], "task").trim().is_empty() {
            return Ok(builder(state, templates, Some("Describe the task first")));
        }
    }
    let selected = ui::text(state, "template").to_owned();
    match verb {
        "copy" | "copy-preview" => return kit::copy(ctx, &prompt(&state["values"]), "Prompt copied").await,
        "preview" => return Ok(preview(state)),
        "save" | "update" => {
            let title = title_of(templates, &selected);
            return Ok(title_form(state, verb == "update", &title, None));
        }
        "store" => return store(ctx, data == true, payload, state, templates).await,
        "template" => {
            let id = kit::field(payload, "value").to_owned();
            let template = templates.iter().find(|t| t["id"] == id.as_str());
            let values = template.map(values_of).unwrap_or_else(blank);
            state["template"] = json!(if template.is_some() { &id } else { "" });
            refill(state, values);
        }
        "new" => {
            state["template"] = json!("");
            refill(state, blank());
        }
        "clear" => refill(state, blank()),
        "back" => {
            let values = state["values"].clone();
            refill(state, values);
        }
        "delete" | "delete-all" => {
            let all = verb == "delete-all";
            let (title, body) = if all {
                ("Delete all templates?".to_owned(), format!("{} saved templates are deleted. This cannot be undone.", templates.len()))
            } else {
                (format!("Delete \"{}\"?", title_of(templates, &selected)), "The template is deleted. This cannot be undone.".to_owned())
            };
            if !kit::confirm(ctx, &title, &body, "Delete").await? {
                return Ok(sdk::unchanged());
            }
            let (left, ()) = change(ctx, move |list| {
                list.retain(|t| !all && t["id"] != selected.as_str());
                Ok(())
            })
            .await?;
            state["template"] = json!("");
            refill(state, blank());
            return Ok(kit::with_notice(builder(state, &left, None), if all { "All templates deleted" } else { "Template deleted" }, true));
        }
        _ => {}
    }
    Ok(builder(state, templates, None))
}

fn builder(state: &mut Value, templates: &[Value], problem: Option<&str>) -> Value {
    let selected = ui::text(state, "template").to_owned();
    let mut view = View::default();
    let mut actions = vec![];
    let mut add = |view: &mut View, kind: &str, title: &str, verb: &str, key: Option<(&str, bool)>| {
        let id = view.button(kind, title, verb, Value::Null);
        if let Some((key, shift)) = key {
            view.shortcut(&id, key, shift);
        }
        actions.push(id);
    };
    add(&mut view, "submit-form", "Copy Prompt", "copy", None);
    add(&mut view, "submit-form", "Preview Prompt", "preview", Some(("y", false)));
    add(&mut view, "submit-form", "Save as Template", "save", Some(("s", false)));
    if !selected.is_empty() {
        add(&mut view, "submit-form", "Update Template", "update", Some(("u", false)));
        add(&mut view, "action", "New Empty Template", "new", Some(("n", false)));
        add(&mut view, "action", "Delete Template", "delete", Some(("d", true)));
    }
    add(&mut view, "action", "Clear Form", "clear", Some(("d", false)));
    if !templates.is_empty() {
        add(&mut view, "action", "Delete All Templates", "delete-all", None);
    }

    let pick = view.hook("template", Value::Null);
    let option = |value: &str, title: &str| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let mut options = vec![option("", "None")];
    options.extend(templates.iter().map(|t| option(ui::text(t, "id"), ui::text(t, "title"))));
    let mut fields = vec![ui::node("Form.Dropdown", json!({"id": "template", "title": "Template", "value": selected, "actionId": pick}), options)];
    let values = state["values"].clone();
    let text = |kind: &str, key: &str, title: &str, placeholder: &str| {
        let mut props = json!({"id": field_id(state, key), "title": title, "placeholder": placeholder, "value": values[key]});
        if let Some(problem) = problem.filter(|_| key == "task") {
            props["error"] = json!(problem);
        }
        ui::node(&format!("Form.{kind}"), props, vec![])
    };
    let choice = |key: &str, title: &str, list: &[&str]| {
        let items = list.iter().map(|v| option(v, v)).collect();
        ui::node("Form.Dropdown", json!({"id": field_id(state, key), "title": title, "value": values[key]}), items)
    };
    fields.push(text("TextField", "role", "Role", "Who the AI should be, such as a travel planner"));
    fields.push(text("TextArea", "task", "Task", "What the AI should do"));
    fields.push(text("TextArea", "reference", "Reference", "Text, data or code to work with"));
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    fields.push(text("TextArea", "format", "Requirements", "One per line or separated by commas"));
    fields.push(text("TextField", "audience", "Audience", "Who will read the result"));
    fields.push(choice("tone", "Tone", TONES));
    fields.push(choice("creativity", "Creativity", CREATIVITY));
    fields.push(ui::node("Form.Separator", json!({}), vec![]));
    fields.push(text("TextArea", "example", "Example", "A sample of the result you want"));
    fields.push(text("TextArea", "meta", "Other Instructions", "Anything else the AI must follow"));
    for (key, label) in [
        ("noEmDash", "Avoid em dashes"),
        ("reasoning", "Explain the reasoning"),
        ("sources", "Name sources"),
        ("summary", "End with a summary"),
    ] {
        fields.push(ui::node("Form.Checkbox", json!({"id": field_id(state, key), "label": label, "value": values[key]}), vec![]));
    }
    let root = ui::node("Form", json!({"navigationTitle": "Prompt Builder", "actionIds": actions}), fields);
    kit::show(view, state, "Prompt Builder", root)
}

fn preview(state: &mut Value) -> Value {
    let mut view = View::default();
    let actions = vec![view.act("Copy Prompt", "copy-preview", Value::Null), view.act("Edit Prompt", "back", Value::Null)];
    let back = view.hook("back", Value::Null);
    let markdown = kit::fenced(&prompt(&state["values"]));
    let root = ui::node("Detail", json!({"markdown": markdown, "navigationTitle": "Preview", "actionIds": actions, "backActionId": back}), vec![]);
    kit::show(view, state, "Preview", root)
}

fn title_form(state: &mut Value, update: bool, title: &str, problem: Option<&str>) -> Value {
    let mut view = View::default();
    let label = if update { "Update Template" } else { "Save Template" };
    let save = view.send(label, "store", update);
    let back = view.hook("back", Value::Null);
    let mut props = json!({"id": "title", "title": "Title", "placeholder": "Template title", "value": title});
    if let Some(problem) = problem {
        props["error"] = json!(problem);
    }
    let root = ui::node(
        "Form",
        json!({"navigationTitle": label, "actionIds": [save], "backActionId": back}),
        vec![ui::node("Form.TextField", props, vec![])],
    );
    kit::show(view, state, label, root)
}

fn title_problem(title: &str, own: Option<&str>, templates: &[Value]) -> Option<&'static str> {
    let taken = |t: &Value| ui::text(t, "title").trim().to_lowercase() == title.to_lowercase() && t["id"].as_str() != own;
    if title.is_empty() {
        Some("Enter a title")
    } else if templates.iter().any(taken) {
        Some("Another template has this title")
    } else {
        None
    }
}

async fn store(ctx: &ExtensionContext, update: bool, payload: &Value, state: &mut Value, templates: &[Value]) -> CoreResult {
    let title = ui::clean_line(kit::field(payload, "title"), 400);
    let own = update.then(|| ui::text(state, "template").to_owned());
    if let Some(problem) = title_problem(&title, own.as_deref(), templates) {
        return Ok(title_form(state, update, &title, Some(problem)));
    }
    let mut template = values_of(&state["values"]);
    let id = own.clone().unwrap_or_else(|| new_id(0));
    template["id"] = json!(id);
    template["title"] = json!(title);
    let (list, ()) = change(ctx, move |list| {
        let full = list.len() >= MAX_TEMPLATES;
        match list.iter_mut().find(|t| own.is_some() && t["id"].as_str() == own.as_deref()) {
            Some(old) => *old = template,
            None if full => return Err(format!("You have {MAX_TEMPLATES} templates. Delete one first.")),
            None => list.push(template),
        }
        Ok(())
    })
    .await?;
    state["template"] = json!(id);
    let values = state["values"].clone();
    refill(state, values);
    Ok(kit::with_notice(builder(state, &list, None), if update { "Template updated" } else { "Template saved" }, true))
}

fn new_id(index: usize) -> String {
    format!("{}-{index}", chrono::Utc::now().timestamp_micros())
}

// ---- Export and import

async fn export(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value, templates: &[Value]) -> CoreResult {
    if templates.is_empty() {
        let mut view = View::default();
        let actions = vec![view.act("Try Again", "retry", Value::Null)];
        return Ok(kit::message(view, state, "No templates to export", "Save a template in Prompt Builder first.", actions));
    }
    if verb != "export" {
        return Ok(export_form(state, templates.len()));
    }
    let name = file_name(kit::field(payload, "filename"))?;
    let path = folder(kit::field(payload, "folder"))?.join(&name);
    let clean: Vec<Value> = templates
        .iter()
        .map(|t| {
            let mut values = values_of(t);
            values["title"] = t["title"].clone();
            values
        })
        .collect();
    let text = serde_json::to_string_pretty(&clean).map_err(|_| "The templates could not be exported")?;
    let place = path.clone();
    let taken = tokio::task::spawn_blocking(move || check_place(&place)).await.map_err(|_| "The folder could not be checked")??;
    if taken && !kit::confirm(ctx, &format!("Replace {name}?"), "A file with this name already exists in the folder.", "Replace").await? {
        return Ok(sdk::unchanged());
    }
    let place = path.clone();
    tokio::task::spawn_blocking(move || write_file(&place, text.as_bytes())).await.map_err(|_| "The file could not be written")??;
    let mut view = View::default();
    let actions = vec![view.act("Export Again", "retry", Value::Null)];
    let body = format!("{} saved in {}", count(clean.len()), path.display());
    Ok(kit::message(view, state, "Templates exported", &body, actions))
}

fn count(n: usize) -> String {
    if n == 1 { "1 template".into() } else { format!("{n} templates") }
}

fn export_form(state: &mut Value, number: usize) -> Value {
    let mut view = View::default();
    let action = view.send("Export Templates", "export", Value::Null);
    let start = dirs::download_dir().or_else(dirs::home_dir).map(|p| p.display().to_string()).unwrap_or_default();
    let fields = vec![
        ui::node("Form.Description", json!({"text": format!("{} will be exported.", count(number))}), vec![]),
        ui::node("Form.TextField", json!({"id": "folder", "title": "Folder", "placeholder": "Full path of a folder", "value": start}), vec![]),
        ui::node("Form.TextField", json!({"id": "filename", "title": "File Name", "placeholder": FILE_NAME, "value": ""}), vec![]),
    ];
    let root = ui::node("Form", json!({"navigationTitle": "Export Templates", "actionIds": [action]}), fields);
    kit::show(view, state, "Export Templates", root)
}

fn folder(typed: &str) -> Result<PathBuf, String> {
    let typed = typed.trim().trim_matches('"');
    let path = match (typed.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(typed),
    };
    if path.is_absolute() { Ok(path) } else { Err("Enter the full path of a folder".into()) }
}

/// Only a plain name, so that the file cannot land outside the chosen folder.
fn file_name(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let name = if typed.is_empty() { FILE_NAME } else { typed };
    let stem = name.split('.').next().unwrap_or_default().trim().to_uppercase();
    let device = matches!(stem.as_str(), "" | "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if device || name.len() > 200 || name.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c)) {
        return Err("Enter a plain file name without \\ / : * ? \" < > |".into());
    }
    Ok(if name.to_lowercase().ends_with(".json") { name.to_owned() } else { format!("{name}.json") })
}

/// Whether the file exists already.
fn check_place(path: &Path) -> Result<bool, String> {
    if !path.parent().is_some_and(Path::is_dir) {
        return Err("This folder does not exist".into());
    }
    if path.is_dir() {
        return Err("A folder with this name already exists".into());
    }
    Ok(path.exists())
}

/// Replaces the file in one step, so a failure never leaves half of it.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let failed = |_| "Tezbar could not write to this folder".to_owned();
    let parent = path.parent().ok_or("This folder does not exist")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(failed)?;
    file.write_all(bytes).and_then(|()| file.as_file().sync_all()).map_err(failed)?;
    file.persist(path).map(|_| ()).map_err(|_| "Tezbar could not write this file".to_owned())
}

async fn import(ctx: &ExtensionContext, verb: &str, payload: &Value, state: &mut Value) -> CoreResult {
    if verb != "import" {
        return Ok(import_form(state));
    }
    let Some(path) = kit::list(&payload["formValues"]["file"]).first().and_then(Value::as_str).map(PathBuf::from) else {
        return Ok(kit::notice("Choose a file first"));
    };
    let entries = tokio::task::spawn_blocking(move || read_file(&path)).await.map_err(|_| "The file could not be read")??;
    let total = entries.len();
    let (_, added) = change(ctx, move |list| merge(list, entries)).await?;
    let mut view = View::default();
    let actions = vec![view.act("Import Another File", "retry", Value::Null)];
    let body = if added == total {
        format!("{} added.", count(added))
    } else {
        format!("{added} of {total} added. The others are not valid templates.")
    };
    Ok(kit::message(view, state, "Templates imported", &body, actions))
}

fn import_form(state: &mut Value) -> Value {
    let mut view = View::default();
    let action = view.send("Import Templates", "import", Value::Null);
    let picker = ui::node("Form.FilePicker", json!({"id": "file", "title": "Template File", "allowMultipleSelection": false}), vec![]);
    let hint = ui::node("Form.Description", json!({"text": "Choose a JSON file made by Export Templates. Your own templates stay."}), vec![]);
    let root = ui::node("Form", json!({"navigationTitle": "Import Templates", "actionIds": [action]}), vec![picker, hint]);
    kit::show(view, state, "Import Templates", root)
}

fn read_file(path: &Path) -> Result<Vec<Value>, String> {
    let file = std::fs::File::open(path).map_err(|_| "The file could not be opened")?;
    let mut bytes = vec![];
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|_| "The file could not be read")?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("The file is larger than 2 MB".into());
    }
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    match serde_json::from_slice(text) {
        Ok(Value::Array(list)) if list.is_empty() => Err("The file contains no templates".into()),
        Ok(Value::Array(list)) => Ok(list),
        Ok(_) => Err("The file is not a list of templates".into()),
        Err(_) => Err("The file is not valid JSON".into()),
    }
}

/// A template needs a title and a task, and nothing unknown or of the wrong type.
fn valid(entry: &Value) -> bool {
    entry.as_object().is_some_and(|map| {
        entry["title"].as_str().is_some_and(|t| !ui::clean_line(t, 400).is_empty())
            && entry["task"].is_string()
            && map.iter().all(|(key, value)| key == "title" || fits(key, value))
    })
}

/// Adds the valid entries and returns how many there were.
fn merge(list: &mut Vec<Value>, entries: Vec<Value>) -> Result<usize, String> {
    let mut titles: std::collections::HashSet<String> = list.iter().map(|t| ui::text(t, "title").to_lowercase()).collect();
    let good: Vec<Value> = entries.into_iter().filter(valid).collect();
    if good.is_empty() {
        return Err("The file contains no valid templates".into());
    }
    if list.len() + good.len() > MAX_TEMPLATES {
        return Err(format!("Tezbar keeps at most {MAX_TEMPLATES} templates. Delete some first."));
    }
    let added = good.len();
    for (i, entry) in good.into_iter().enumerate() {
        let title = ui::clean_line(ui::text(&entry, "title"), 400);
        let names = std::iter::once(title.clone()).chain((1..).map(|n| format!("{title} ({n})")));
        let unique = names.take(MAX_TEMPLATES + 2).find(|n| !titles.contains(&n.to_lowercase())).unwrap_or(title);
        titles.insert(unique.to_lowercase());
        let mut template = values_of(&entry);
        template["id"] = json!(new_id(i));
        template["title"] = json!(unique);
        list.push(template);
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_contains_only_what_was_filled_in() {
        let mut values = blank();
        values["task"] = json!(" Напиши письмо 👋 ");
        assert_eq!(prompt(&values), "Task:\nНапиши письмо 👋");
        values["role"] = json!("editor");
        values["format"] = json!("Up to 1,000 words, no jargon\n- JSON,,");
        values["tone"] = json!("Formal");
        values["creativity"] = json!("High");
        values["summary"] = json!(true);
        let text = prompt(&values);
        assert!(text.starts_with("Role: editor\n\nTask:"), "{text}");
        assert!(text.contains("- Up to 1,000 words\n- no jargon\n- JSON\n\n"), "{text}");
        assert!(text.contains("Tone: formal") && text.contains("creative risks") && text.ends_with("main points."), "{text}");
    }

    #[test]
    fn import_checks_every_entry_and_keeps_titles_unique() {
        let mut list = vec![json!({"id": "1", "title": "Mail"})];
        let entries = vec![
            json!({"title": "mail", "task": "a"}),
            json!({"title": "Mail", "task": "b", "tone": "Formal", "summary": true}),
            json!({"title": "Bad tone", "task": "b", "tone": "Angry"}),
            json!({"title": "Unknown", "task": "b", "extra": 1}),
            json!({"title": " ", "task": "b"}),
            json!({"title": "No task"}),
            json!("text"),
        ];
        assert_eq!(merge(&mut list, entries), Ok(2));
        assert_eq!(list[1]["title"], "mail (1)");
        assert_eq!(list[2]["title"], "Mail (2)");
        assert_eq!(list[2]["tone"], "Formal");
        assert_ne!(list[1]["id"], list[2]["id"]);
        assert!(merge(&mut list, vec![json!(1)]).is_err());
    }

    #[test]
    fn file_names_stay_in_the_folder() {
        assert_eq!(file_name("").unwrap(), FILE_NAME);
        assert_eq!(file_name("Мои шаблоны").unwrap(), "Мои шаблоны.json");
        assert_eq!(file_name("a.JSON").unwrap(), "a.JSON");
        for bad in ["../x", "a\\b", "C:x", "nul", "COM1.json", ".", "a\nb"] {
            assert!(file_name(bad).is_err(), "{bad}");
        }
        assert!(folder("relative").is_err());
    }

    #[test]
    fn titles_are_unique_without_regard_to_case() {
        let list = [json!({"id": "1", "title": "Mail"})];
        assert!(title_problem("MAIL", None, &list).is_some());
        assert!(title_problem("MAIL", Some("1"), &list).is_none());
        assert!(title_problem("", None, &list).is_some());
    }
}
