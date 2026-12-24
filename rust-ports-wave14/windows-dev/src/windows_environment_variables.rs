//! User and system environment variables, and the folders in PATH.
use crate::detached::Launch;
use crate::process::without_credentials;
use crate::registry::{self, Scope, Variable};
use crate::{kit, places};
use serde_json::{json, Value};
use std::path::Path;
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui::{self, View};

const BACKUPS: &str = "path-backups";
const KEPT_BACKUPS: usize = 10;
const SCOPES: [Scope; 2] = [Scope::User, Scope::System];
/// Windows or most programs stop working without these.
const PROTECTED: [&str; 9] =
    ["PATH", "PATHEXT", "COMSPEC", "SYSTEMROOT", "WINDIR", "OS", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS", "SYSTEMDRIVE"];
const SECRET_WORDS: [&str; 7] = ["KEY", "SECRET", "TOKEN", "PASSWORD", "PASSWD", "CREDENTIAL", "PRIVATE"];

fn is_protected(name: &str) -> bool {
    PROTECTED.iter().any(|known| known.eq_ignore_ascii_case(name))
}

/// The value may be a secret, so it is never shown, only copied.
fn is_secret(variable: &Variable) -> bool {
    let name = variable.name.to_uppercase();
    SECRET_WORDS.iter().any(|word| name.contains(word)) || without_credentials(&variable.value) != variable.value
}

fn check_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name".into());
    }
    if name.len() > 255 || name.contains('=') || name.contains(char::is_control) {
        return Err("A name can have up to 255 characters and no = in it".into());
    }
    Ok(name)
}

fn check_value(value: &str) -> Result<(), String> {
    if value.contains(char::is_control) {
        return Err("A value cannot have line breaks in it".into());
    }
    if value.encode_utf16().count() > 32_000 {
        return Err("Windows allows at most 32,000 characters in a value".into());
    }
    Ok(())
}

/// Whether `%NAME%` occurs in a value.
fn refers(value: &str) -> bool {
    value.split('%').skip(1).step_by(2).any(|name| !name.is_empty()) && value.matches('%').count() > 1
}

async fn read(ctx: &ExtensionContext, scope: Scope) -> Result<Vec<Variable>, String> {
    let data = ctx.paths.data_dir.clone();
    kit::blocking(move || registry::read(&data, scope)).await?
}

async fn write(ctx: &ExtensionContext, scope: Scope, name: &str, new: Option<(String, bool)>) -> Result<(), String> {
    let (data, name) = (ctx.paths.data_dir.clone(), name.to_owned());
    let change = move || registry::change(&data, scope, &name, new.as_ref().map(|(value, expand)| (value.as_str(), *expand)));
    kit::blocking(change).await?
}

fn find<'a>(list: &'a [Variable], name: &str) -> Option<&'a Variable> {
    list.iter().find(|v| v.name.eq_ignore_ascii_case(name))
}

async fn system_dialog() -> CoreResult {
    let program = places::program("rundll32").ok_or("The Windows dialog was not found")?;
    let mut launch = Launch::new(&program, ["sysdm.cpl,EditEnvironmentVariables"]);
    launch.console = false;
    launch.start().await?;
    Ok(sdk::unchanged())
}

// ------------------------------------------------------------------ all variables

fn description(variable: &Variable, scope: Scope) -> Value {
    let name = ui::escape_markdown(&variable.name);
    let text = if is_secret(variable) {
        format!("## {name}\n\nThe value is hidden because it may be a secret. You can copy it.")
    } else if ["PATH", "PATHEXT"].iter().any(|n| variable.name.eq_ignore_ascii_case(n)) {
        let entries: Vec<String> = split(&variable.value).iter().take(300).map(|e| format!("- {}", ui::escape_markdown(e))).collect();
        format!("## {name}\n\n{}", entries.join("\n"))
    } else {
        format!("## {name}\n\n{}", kit::fence(&ui::bounded(&variable.value, 8000)))
    };
    let mut detail = ui::node("List.Item.Detail", json!({"markdown": text}), vec![]);
    let kind = if variable.expand { "Text with references to other variables" } else { "Text" };
    let label = |title: &str, text: &str| kit::label("List.Item.Detail.Metadata", title, text);
    let scope = if scope == Scope::User { "User" } else { "System" };
    detail["metadata"] = ui::node("List.Item.Detail.Metadata", json!({}), vec![label("Scope", scope), label("Type", kind)]);
    detail
}

async fn list_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("list");
    let (query, filter) = (ui::text(state, "query").to_owned(), ui::text(state, "filter").to_owned());
    let mut view = View::default();
    let general = [
        view.action("Add Variable", "add", Value::Null),
        view.action("Open Windows Dialog", "dialog", Value::Null),
        view.action("Refresh", "reload", Value::Null),
    ];
    let mut sections = vec![];
    for scope in SCOPES.into_iter().filter(|s| !SCOPES.iter().any(|s| s.id() == filter) || s.id() == filter) {
        let all = read(ctx, scope).await?;
        let shown = |v: &&Variable| kit::matches(&query, &if is_secret(v) { v.name.clone() } else { format!("{} {}", v.name, v.value) });
        let found: Vec<&Variable> = all.iter().filter(shown).collect();
        let row = |variable: &&Variable| {
            let data = json!({"scope": scope.id(), "name": variable.name});
            let mut actions = vec![
                view.action("Copy Value", "copy-value", data.clone()),
                view.action("Copy Name", "copy", variable.name.as_str()),
                view.action("Copy as Set Command", "copy-command", data.clone()),
                view.action("Edit Variable", "edit", data.clone()),
            ];
            if !is_protected(&variable.name) {
                actions.push(view.action("Delete Variable", "delete", data));
            }
            actions.extend(general.iter().cloned());
            let value = if is_secret(variable) { "••••••••".into() } else { ui::clean_line(&variable.value, 120) };
            let icon = if is_secret(variable) { "Lock" } else { "Code" };
            let mut row = kit::row(&format!("{} {}", scope.id(), variable.name), &variable.name, &value, json!(icon), &[], actions);
            row["children"] = json!([description(variable, scope)]);
            row
        };
        let rows: Vec<Value> = found.iter().take(kit::PAGE).map(row).collect();
        if !rows.is_empty() {
            let title = if scope == Scope::User { "User variables" } else { "System variables" };
            let more = if found.len() > kit::PAGE { format!(", first {} shown", kit::PAGE) } else { String::new() };
            sections.push(ui::section(&format!("{title} · {}{more}", found.len()), rows));
        }
    }
    let empty = sections.is_empty();
    if empty {
        sections.push(kit::nothing("No variables found", "Try another name or scope.", &general));
    }
    let mut root = kit::list("Name or value", sections, &[]);
    root["props"]["isShowingDetail"] = json!(!empty);
    let filter = if filter.is_empty() { "All" } else { &filter };
    root["props"]["searchBarAccessory"] =
        view.dropdown("Scope", filter, "filter", [("All", "All"), ("User", "User"), ("Machine", "System")].into_iter());
    Ok(view.finish(state, "Environment Variables", root))
}

/// The form for a new variable. `saved` holds the text that a saved form has to lose.
fn add_form(state: &mut Value, saved: Option<&Value>) -> Value {
    state["screen"] = json!("form");
    let mut view = View::default();
    let save = view.submit("Add Variable", "save-new", Value::Null);
    let mut name = kit::field("Form.TextField", "name", "Name", "", "MY_VARIABLE");
    let mut value = kit::field("Form.TextField", "value", "Value", "", "The value");
    if let Some(typed) = saved {
        kit::clear(&mut name, ui::text(typed, "name"));
        kit::clear(&mut value, ui::text(typed, "value"));
    }
    let option = |value: &str, title: &str| ui::node("Form.Dropdown.Item", json!({"value": value, "title": title}), vec![]);
    let scope = ui::node(
        "Form.Dropdown",
        json!({"id": "scope", "title": "Scope", "defaultValue": "User"}),
        vec![option("User", "User (only you)"), option("Machine", "System (everyone, needs administrator rights)")],
    );
    let hint = kit::note("Programs that are already open see the change only after a restart.");
    let mut root = ui::node("Form", json!({"actionIds": [save]}), vec![name, value, scope, hint]);
    if state["inside"] == true {
        kit::back(&mut view, &mut root);
    }
    view.finish(state, "Add Environment Variable", root)
}

fn edit_form(state: &mut Value, variable: &Variable, scope: Scope) -> Value {
    state["screen"] = json!("form");
    let mut view = View::default();
    let save = view.submit("Save Value", "save", json!({"scope": scope.id(), "name": variable.name}));
    let (field, hint) = if is_secret(variable) {
        (kit::field("Form.PasswordField", "value", "New value", "", "Type the new value"), "The current value is hidden because it may be a secret.")
    } else {
        (kit::field("Form.TextField", "value", "Value", &variable.value, ""), "Programs that are already open see the change only after a restart.")
    };
    let title = format!("{} ({} variable)", ui::clean_line(&variable.name, 200), scope.word());
    let mut root = ui::node("Form", json!({"actionIds": [save]}), vec![field, kit::note(&title), kit::note(hint)]);
    kit::back(&mut view, &mut root);
    view.finish(state, "Edit Variable", root)
}

async fn list_action(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let (scope, name) = (Scope::of(ui::text(data, "scope")), ui::text(data, "name").to_owned());
    let values = &payload["formValues"];
    let notice = match verb {
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Name copied").await,
        "dialog" => return system_dialog().await,
        "add" => {
            state["inside"] = json!(true);
            return Ok(add_form(state, None));
        }
        "filter" => {
            state["filter"] = values["value"].clone();
            return list_view(ctx, state).await;
        }
        "save-new" => {
            let (name, value) = (check_name(ui::text(values, "name"))?.to_owned(), ui::text(values, "value").to_owned());
            check_value(&value)?;
            let scope = Scope::of(ui::text(values, "scope"));
            let list = read(ctx, scope).await?;
            let known = find(&list, &name);
            if let Some(known) = known {
                if is_protected(&name) {
                    return Err(format!("{} already exists and Windows needs it. Edit it instead.", known.name));
                }
                let detail = format!("A {} variable with this name already exists. Its value is lost.", scope.word());
                if !kit::confirm(ctx, &format!("Replace {}?", known.name), &detail, "Replace").await? {
                    return Ok(sdk::unchanged());
                }
            }
            let expand = refers(&value) || known.is_some_and(|k| k.expand);
            write(ctx, scope, known.map_or(&name, |k| &k.name), Some((value, expand))).await?;
            let notice = format!("{name} saved");
            if state["inside"] != true {
                return Ok(kit::with_notice(add_form(state, Some(values)), &notice, true));
            }
            notice
        }
        "back" | "reload" => return list_view(ctx, state).await,
        _ => {
            let list = read(ctx, scope).await?;
            let Some(variable) = find(&list, &name) else {
                return Ok(kit::with_notice(list_view(ctx, state).await?, "That variable no longer exists", false));
            };
            match verb {
                "copy-value" => return ui::copy_text(ctx, &variable.value, "Value copied").await,
                "copy-command" => {
                    return ui::copy_text(ctx, &format!("set \"{}={}\"", variable.name, variable.value), "Command copied").await;
                }
                "edit" => return Ok(edit_form(state, variable, scope)),
                "save" => {
                    let value = ui::text(values, "value").to_owned();
                    check_value(&value)?;
                    if value.is_empty() && (is_secret(variable) || is_protected(&name)) {
                        return Err("Type the new value".into());
                    }
                    if name.eq_ignore_ascii_case("PATH") {
                        back_up(ctx, scope, &variable.value).await?;
                    }
                    let expand = variable.expand || refers(&value);
                    write(ctx, scope, &variable.name, Some((value, expand))).await?;
                    format!("{name} saved")
                }
                "delete" => {
                    if is_protected(&name) {
                        return Err(format!("{name} cannot be deleted, because Windows needs it"));
                    }
                    let detail = format!("The {} variable and its value are removed for good.", scope.word());
                    if !kit::confirm(ctx, &format!("Delete {name}?"), &detail, "Delete").await? {
                        return Ok(sdk::unchanged());
                    }
                    write(ctx, scope, &name, None).await?;
                    format!("{name} deleted")
                }
                _ => return Ok(sdk::unchanged()),
            }
        }
    };
    Ok(kit::with_notice(list_view(ctx, state).await?, &notice, true))
}

// ------------------------------------------------------------------ PATH

/// The entries of a PATH. A semicolon inside quotes belongs to the entry.
fn split(path: &str) -> Vec<String> {
    let mut quoted = false;
    let parts = path.split(|c| {
        quoted ^= c == '"';
        c == ';' && !quoted
    });
    parts.map(str::trim).filter(|entry| !entry.is_empty()).map(str::to_owned).collect()
}

/// An entry in the form in which two spellings of one folder are equal.
fn plain(entry: &str) -> String {
    entry.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Replaces `%NAME%` by the variable's value; unknown names stay as they are.
fn expanded(entry: &str, known: &[(String, String)]) -> String {
    let mut text = entry.trim_matches('"').to_owned();
    // A value may refer to another variable, but not without end.
    for _ in 0..5 {
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some((before, after)) = rest.split_once('%') {
            out.push_str(before);
            let found = after.split_once('%').and_then(|(name, tail)| {
                known.iter().find(|(n, _)| !name.is_empty() && n.eq_ignore_ascii_case(name)).map(|(_, value)| (value, tail))
            });
            match found {
                Some((value, tail)) => {
                    out.push_str(value);
                    rest = tail;
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        if out == text || out.len() > 32_000 {
            break;
        }
        text = out;
    }
    text
}

/// What is wrong with an entry, or nothing.
fn verdict(entry: &str, known: &[(String, String)]) -> &'static str {
    let path = expanded(entry, known);
    if path.starts_with(r"\\") {
        // Asking an unreachable server can take a minute.
        "Network folder, not checked"
    } else if Path::new(&path).is_dir() {
        ""
    } else {
        "Folder not found"
    }
}

async fn path_view(ctx: &ExtensionContext, state: &mut Value) -> CoreResult {
    state["screen"] = json!("path");
    let (user, system) = (read(ctx, Scope::User).await?, read(ctx, Scope::System).await?);
    let mut known: Vec<(String, String)> = [&user, &system].into_iter().flatten().map(|v| (v.name.clone(), v.value.clone())).collect();
    known.extend(std::env::vars());
    known.extend(places::environment().into_iter().map(|(name, value)| (name.to_owned(), value.to_string_lossy().into_owned())));
    let query = ui::text(state, "query").to_owned();
    let backups = sdk::read_store(ctx, BACKUPS).await?;
    let mut view = View::default();
    let general = [view.action("Refresh", "reload", Value::Null), view.action("Open Windows Dialog", "dialog", Value::Null)];
    let mut sections = vec![];
    for (scope, list) in [(Scope::User, &user), (Scope::System, &system)] {
        let value = find(list, "PATH").map(|v| v.value.clone()).unwrap_or_default();
        let entries = split(&value);
        // Changes are refused when the PATH was changed elsewhere after this drawing.
        state["paths"][scope.id()] = json!(value);
        let (check, names) = (entries.clone(), known.clone());
        let verdicts = kit::blocking(move || check.iter().map(|e| verdict(e, &names)).collect::<Vec<_>>()).await?;
        let mut extra = vec![view.action(&format!("Add to {} PATH", if scope == Scope::User { "User" } else { "System" }), "add", scope.id())];
        if backups[scope.id()].as_array().is_some_and(|b| !b.is_empty()) {
            extra.push(view.action(&format!("Undo Last {} PATH Change", if scope == Scope::User { "User" } else { "System" }), "undo", scope.id()));
        }
        extra.extend(general.iter().cloned());
        let mut rows = vec![];
        for (index, (entry, verdict)) in entries.iter().zip(verdicts).enumerate().filter(|(_, (e, _))| kit::matches(&query, e)).take(300) {
            let twin = entries.iter().take(index).any(|other| plain(other) == plain(entry));
            let data = |to: usize| json!({"scope": scope.id(), "from": index, "to": to});
            let mut actions = vec![view.action("Copy Path", "copy", entry.as_str())];
            if index > 0 {
                actions.push(view.action("Move Up", "move", data(index - 1)));
            }
            if index + 1 < entries.len() {
                actions.push(view.action("Move Down", "move", data(index + 1)));
            }
            actions.push(view.action("Remove Entry", "remove", data(index)));
            actions.extend(extra.iter().cloned());
            let icon = match verdict {
                "" => json!({"source": "CheckmarkCircle", "tintColor": "green"}),
                "Folder not found" => json!({"source": "XMarkCircle", "tintColor": "red"}),
                _ => json!("Network"),
            };
            let notes = [verdict, if twin { "Listed twice" } else { "" }];
            rows.push(kit::row(&format!("{} {index}", scope.id()), entry, "", icon, &notes, actions));
        }
        if rows.is_empty() && query.trim().is_empty() {
            rows.push(kit::row(&format!("{} none", scope.id()), "No entries yet", "", json!("Folder"), &[], extra));
        }
        if !rows.is_empty() {
            let title = if scope == Scope::User { "User PATH" } else { "System PATH" };
            sections.push(ui::section(&format!("{title} · {}", kit::plural(entries.len(), "entry", "entries")), rows));
        }
    }
    if sections.is_empty() {
        sections.push(kit::nothing("Nothing matches", "Try another part of a path.", &general));
    }
    Ok(view.finish(state, "Edit PATH", kit::list("Search in PATH", sections, &[])))
}

async fn back_up(ctx: &ExtensionContext, scope: Scope, value: &str) -> Result<(), String> {
    let value = value.to_owned();
    let save = move |store: &mut Value| {
        let mut list = store[scope.id()].as_array().cloned().unwrap_or_default();
        list.push(json!({"time": chrono::Utc::now().to_rfc3339(), "value": value}));
        let extra = list.len().saturating_sub(KEPT_BACKUPS);
        store[scope.id()] = json!(list.split_off(extra));
        Ok(())
    };
    sdk::update_store(ctx, BACKUPS, save).await.map(|_| ())
}

/// Stores a new PATH after keeping the old one. `seen` is the PATH that the person was looking at.
async fn write_path(ctx: &ExtensionContext, scope: Scope, seen: &str, entries: &[String]) -> Result<(), String> {
    let list = read(ctx, scope).await?;
    let old = find(&list, "PATH");
    if old.map_or("", |v| &v.value) != seen {
        return Err("PATH was changed somewhere else. Refresh and try again.".into());
    }
    let value = entries.join(";");
    check_value(&value)?;
    let expand = old.is_none_or(|v| v.expand) || refers(&value);
    back_up(ctx, scope, seen).await?;
    let done = write(ctx, scope, old.map_or("Path", |v| &v.name), Some((value, expand))).await;
    if done.is_err() {
        drop_backup(ctx, scope).await?;
    }
    done
}

async fn drop_backup(ctx: &ExtensionContext, scope: Scope) -> Result<(), String> {
    let save = move |store: &mut Value| {
        if let Some(list) = store[scope.id()].as_array_mut() {
            list.pop();
        }
        Ok(())
    };
    sdk::update_store(ctx, BACKUPS, save).await.map(|_| ())
}

fn path_form(state: &mut Value, scope: Scope) -> Value {
    state["screen"] = json!("form");
    let mut view = View::default();
    let save = view.submit("Add Entry", "save", scope.id());
    let hint = if scope == Scope::User { "Added to the end of your own PATH." } else { "Added to the end of the PATH of everyone. Windows asks for administrator rights." };
    let fields = vec![kit::field("Form.TextField", "path", "Folder", "", r"C:\path\to\folder"), kit::note(hint)];
    let mut root = ui::node("Form", json!({"actionIds": [save]}), fields);
    kit::back(&mut view, &mut root);
    view.finish(state, "Add to PATH", root)
}

async fn path_action(ctx: &ExtensionContext, verb: &str, data: &Value, payload: &Value, state: &mut Value) -> CoreResult {
    let scope = Scope::of(data.as_str().unwrap_or_else(|| ui::text(data, "scope")));
    let seen = ui::text(&state["paths"], scope.id()).to_owned();
    let mut entries = split(&seen);
    let place = |key: &str| data[key].as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n < entries.len());
    let (from, to) = (place("from"), place("to"));
    let notice = match verb {
        "copy" => return ui::copy_text(ctx, data.as_str().unwrap_or_default(), "Path copied").await,
        "dialog" => return system_dialog().await,
        "add" => return Ok(path_form(state, scope)),
        "save" => {
            let typed = ui::text(&payload["formValues"], "path").trim().to_owned();
            if typed.is_empty() {
                return Err("Type a folder".into());
            }
            let quoted = typed.len() > 2 && typed.starts_with('"') && typed.ends_with('"');
            if split(&typed).len() != 1 || (typed.contains('"') && !quoted) {
                return Err("Add one folder at a time".into());
            }
            if entries.iter().any(|e| plain(e) == plain(&typed)) {
                return Err("That folder is already in this PATH".into());
            }
            entries.push(typed);
            "Entry added"
        }
        "move" => {
            let (Some(from), Some(to)) = (from, to) else { return path_view(ctx, state).await };
            entries.swap(from, to);
            "Entry moved"
        }
        "remove" => {
            let Some(index) = from else { return path_view(ctx, state).await };
            let title = format!("Remove {} from the {} PATH?", ui::clean_line(&entries[index], 300), scope.word());
            if !kit::confirm(ctx, &title, "The folder itself is not deleted. You can undo this.", "Remove").await? {
                return Ok(sdk::unchanged());
            }
            entries.remove(index);
            "Entry removed"
        }
        "undo" => {
            let store = sdk::read_store(ctx, BACKUPS).await?;
            let last = store[scope.id()].as_array().and_then(|list| list.last()).cloned().ok_or("There is nothing to undo")?;
            let before = split(ui::text(&last, "value"));
            let detail = format!("It goes back to the {} it had before the last change made here.", kit::plural(before.len(), "entry", "entries"));
            if !kit::confirm(ctx, &format!("Undo the last change of the {} PATH?", scope.word()), &detail, "Undo").await? {
                return Ok(sdk::unchanged());
            }
            write_path(ctx, scope, &seen, &before).await?;
            // The change just undone and the backup that `write_path` made of it.
            drop_backup(ctx, scope).await?;
            drop_backup(ctx, scope).await?;
            return Ok(kit::with_notice(path_view(ctx, state).await?, "PATH restored", true));
        }
        _ => return path_view(ctx, state).await,
    };
    write_path(ctx, scope, &seen, &entries).await?;
    Ok(kit::with_notice(path_view(ctx, state).await?, notice, true))
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    match op {
        "extension:run-command" => *state = json!({}),
        "extension:search-text-changed" => state["query"] = json!(ui::bounded(ui::text(payload, "searchText"), 500)),
        "extension:invoke-action" => {
            if let Some((verb, data)) = ui::route(state, payload) {
                return if command == "edit-path" {
                    path_action(ctx, &verb, &data, payload, state).await
                } else {
                    list_action(ctx, &verb, &data, payload, state).await
                };
            }
        }
        _ => return Ok(sdk::unchanged()),
    }
    match command {
        "list-envvars" => list_view(ctx, state).await,
        "edit-path" => path_view(ctx, state).await,
        _ => Ok(add_form(state, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variable(name: &str, value: &str) -> Variable {
        Variable { name: name.into(), value: value.into(), expand: false }
    }

    #[test]
    fn path_entries_survive_quotes_and_gaps() {
        assert_eq!(split(r#"C:\a;; "C:\b;c" ;%X%\bin;"#), [r"C:\a", r#""C:\b;c""#, r"%X%\bin"]);
        assert!(split("").is_empty());
        assert_eq!(plain(r#""C:/Tools\""#), plain(r"c:\tools"));
    }

    #[test]
    fn references_are_replaced() {
        let known = [("Home".to_owned(), r"C:\Дом".to_owned()), ("Bin".into(), r"%HOME%\bin".into()), ("Loop".into(), "%Loop%x".into())];
        assert_eq!(expanded(r"%BIN%\x", &known), r"C:\Дом\bin\x");
        assert_eq!(expanded(r"100%\%Nope%", &known), r"100%\%Nope%");
        assert_eq!(expanded("%%", &known), "%%");
        assert!(expanded("%Loop%", &known).len() < 100);
        assert!(refers("%A%") && refers(r"C:\x;%A%") && !refers("100%") && !refers("%%") && !refers(""));
    }

    #[test]
    fn missing_folders_are_noticed() {
        let temp = tempfile::tempdir().unwrap();
        let known = [("T".to_owned(), temp.path().to_string_lossy().into_owned())];
        assert_eq!(verdict("%T%", &known), "");
        assert_eq!(verdict(r"%T%\none", &known), "Folder not found");
        assert_eq!(verdict(r"\\no-such-server\x", &known), "Network folder, not checked");
    }

    #[test]
    fn possible_secrets_are_recognised() {
        for (name, value) in [("OPENAI_API_KEY", "x"), ("gh_token", "x"), ("DATABASE_URL", "postgres://me:pw@h/db")] {
            assert!(is_secret(&variable(name, value)), "{name}");
        }
        assert!(!is_secret(&variable("JAVA_HOME", r"C:\java")));
        let text = description(&variable("MY_SECRET", "hunter2"), Scope::User).to_string();
        assert!(!text.contains("hunter2") && !text.contains("hun"));
    }

    #[test]
    fn names_and_values_are_checked() {
        assert_eq!(check_name("  ПУТЬ "), Ok("ПУТЬ"));
        for wrong in ["", " ", "A=B", "A\0", &"x".repeat(256)] {
            assert!(check_name(wrong).is_err());
        }
        assert!(check_value("🚀 ok").is_ok() && check_value("a\nb").is_err() && check_value(&"x".repeat(32_001)).is_err());
        assert!(is_protected("Path") && !is_protected("PATH2"));
    }
}
