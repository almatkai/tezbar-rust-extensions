//! Zsh Aliases: shows, adds, changes and removes the aliases in the user's zsh files.
use crate::kit::{self, Panel, Step, View};
use files::{Alias, Shown};
use serde_json::{json, Value};
use tezbar_extension_sdk::{self as sdk, CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

mod files;
mod syntax;

const LATER: &str = "Open a new terminal window, or run \"source\" with this file, to use the change.";

fn form(state: &mut Value, alias: Option<&Alias>, choices: &[&str]) -> Value {
    let mut view = View::default();
    let n = kit::top(state)["n"].as_i64().unwrap_or_default();
    let title = if alias.is_some() { "Edit Alias" } else { "Add Alias" };
    let action = view.send(if alias.is_some() { "Update Alias" } else { "Add Alias" }, "save", Value::Null);
    let (name, command) = alias.map_or(("", ""), |alias| (&alias.name, &alias.command));
    let mut fields = vec![
        kit::field("TextField", &format!("name-{n}"), "Alias Name", name, "For example ll"),
        kit::field("TextField", &format!("command-{n}"), "Alias Command", command, "For example ls -la"),
    ];
    match alias {
        Some(alias) => fields.push(kit::remark("Configuration File", &format!("~/{}", alias.file))),
        None => {
            let options: Vec<(&str, &str)> = choices.iter().map(|file| (*file, *file)).collect();
            fields.push(kit::choice(&format!("file-{n}"), "Configuration File", choices.first().unwrap_or(&""), &options));
        }
    }
    fields.push(kit::remark("", LATER));
    kit::finish(state, view, title, kit::form(&[action], fields))
}

fn row(view: &mut View, alias: &Alias) -> Value {
    let mut actions = vec![];
    if alias.simple {
        actions.push(view.act("Edit Alias", "edit", json!(alias)));
        actions.push(view.danger("Remove Alias", "remove", json!(alias)));
    }
    actions.push(view.act("Copy Alias Command", "copy", alias.command.as_str()));
    actions.push(view.act("Copy Alias Name", "copy", alias.name.as_str()));
    actions.push(view.act("Paste Alias Command", "paste", alias.command.as_str()));
    actions.push(view.act("Add New Alias", "add", Value::Null));
    actions.push(view.act("Refresh", "again", Value::Null));
    let kind = match alias.flag.as_str() {
        "" => "",
        "-g" => "global",
        "-s" => "suffix",
        other => other,
    };
    let fixed = if alias.simple { "" } else { "read-only" };
    let key = format!("{}:{}", alias.file, alias.line);
    kit::row(&key, &kit::line(&alias.name), &kit::line(&alias.command), "", &[kind, fixed, &alias.file], &actions)
}

fn list(state: &mut Value, shown: &Shown) -> Value {
    let (mut view, query) = (View::default(), kit::query(state));
    let add = view.act("Add New Alias", "add", Value::Null);
    let again = view.act("Refresh", "again", Value::Null);
    let mut rows: Vec<Value> = vec![];
    for file in &shown.unreadable {
        rows.push(kit::row(file, &format!("{file} could not be read"), "Check that you may open this file", "⚠️", &[], &[again.clone(), add.clone()]));
    }
    let found = shown.aliases.iter().filter(|alias| kit::matches(&query, &[&alias.name, &alias.command]));
    rows.extend(found.take(500).map(|alias| row(&mut view, alias)));
    if rows.is_empty() {
        let (title, text) = if shown.aliases.is_empty() {
            ("No Aliases Found", "There is no alias in ~/.zshrc, ~/.zsh_aliases or ~/.aliases.")
        } else {
            ("No Matching Aliases", "Try another word.")
        };
        return kit::notice(state, view, title, text, &[add, again]);
    }
    kit::finish(state, view, "Zsh Aliases", ui::node("List", json!({"searchBarPlaceholder": "Search aliases"}), rows))
}

async fn show(state: &mut Value) -> CoreResult {
    let screen = kit::top(state);
    match ui::text(&screen, "screen") {
        "add" => {
            let choices = kit::blocking(|| Ok(files::choices())).await?;
            Ok(form(state, None, &choices))
        }
        "edit" => {
            let alias = alias(&screen["alias"])?;
            Ok(form(state, Some(&alias), &[]))
        }
        _ => {
            let shown = kit::blocking(files::all).await?;
            Ok(list(state, &shown))
        }
    }
}

fn alias(value: &Value) -> Result<Alias, String> {
    serde_json::from_value(value.clone()).map_err(|_| "This alias no longer exists".into())
}

async fn save(payload: &Value, state: &Value) -> Result<&'static str, String> {
    let screen = kit::top(state);
    let n = screen["n"].as_i64().unwrap_or_default();
    let entered = |id: &str| ui::text(&payload["formValues"], &format!("{id}-{n}")).trim().to_owned();
    let (name, command, file) = (entered("name"), entered("command"), entered("file"));
    let old = if screen["screen"] == "edit" { Some(alias(&screen["alias"])?) } else { None };
    // A name that is there already is fine, whatever it looks like.
    if old.as_ref().is_none_or(|old| old.name != name) {
        syntax::check_name(&name)?;
    }
    syntax::check_command(&command)?;
    kit::blocking(move || match old {
        Some(old) => files::update(&old, &name, &command).map(|()| "Alias updated"),
        None => files::add(&name, &command, &file).map(|()| "Alias added"),
    })
    .await
}

pub async fn handle(ctx: &ExtensionContext, _command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    let (verb, data) = match kit::step(ctx, op, payload, state, json!({"screen": "list", "q": ""})).await? {
        Step::Done(reply) => return Ok(reply),
        Step::Show => return show(state).await,
        Step::Verb(verb, data) => (verb, data),
    };
    match verb.as_str() {
        // The app keeps what is typed by the id of a field, so every form gets new ones.
        "add" => kit::push(state, json!({"screen": "add", "n": kit::now()})),
        "edit" => kit::push(state, json!({"screen": "edit", "n": kit::now(), "alias": data})),
        "paste" => return kit::paste(ctx, data.as_str().unwrap_or_default()).await,
        "save" => {
            let done = save(payload, state).await?;
            kit::pop(state);
            return Ok(kit::say(show(state).await?, done));
        }
        "remove" => {
            let alias = alias(&data)?;
            let text = format!("The line is deleted from ~/{}. This cannot be undone.", alias.file);
            if !kit::confirm(ctx, &format!("Remove the alias \"{}\"?", kit::line(&alias.name)), &text, "Remove").await? {
                return Ok(sdk::unchanged());
            }
            kit::blocking(move || files::remove(&alias)).await?;
            return Ok(kit::say(show(state).await?, "Alias removed"));
        }
        _ => {}
    }
    show(state).await
}
